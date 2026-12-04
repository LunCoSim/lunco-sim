// ── Battery envelope and solar-clearance regression ─────────────────────────
//
// Runs against `scenes/tests/battery_mounts.usda`. USD owns the component
// dimensions and host transforms; this scenario observes the composed
// collision bounds through QueryUsdPrim. The check is about physical
// placement: the case must have its authored size, fit inside the chassis,
// and leave the solar-panel envelope clear. The array's electrical area must
// match the cell surface the rover actually carries.

const EPS = 0.0001;
const MIN_SOLAR_CLEARANCE = 0.05;
const AREA_TOLERANCE = 0.01;
const REGOLITH_TIRE_MU = 0.6;
const WAIT_S = 30.0;

fn rover_descendants() {
    let reads = [];
    for rover in ["Skid", "SixWheel", "RockerBogie", "Rucheyok"] {
        for entity in vessel_descendants(find_path("/BatteryMountsTest/" + rover)) { reads.push(entity); }
    }
    reads
}

fn simulation_dependencies(me, ctx) {
    #{
        modelica_entities: [
            find_path("/BatteryMountsTest/Skid"),
            find_path("/BatteryMountsTest/SixWheel"),
            find_path("/BatteryMountsTest/RockerBogie"),
            find_path("/BatteryMountsTest/Rucheyok"),
        ],
        entity_reads: rover_descendants(),
        entity_writes: [], query_reads: ["QueryUsdPrim"], required_inputs: [],
    }
}

fn wheel_projection_ok(root_path, spec) {
    let root = find_path(root_path);
    if root == () || root < 0 { return false; }
    vessel_wheels_match(root, spec[3], 0, spec[4], spec[5], spec[6], spec[7], REGOLITH_TIRE_MU)
}

fn query_ok(record) {
    record != () && record.ok != false
}

// Composed collision AABB of one prim in canonical stage coordinates. The
// bounds come from the shared collision reader, so they reflect the composed
// xformOpOrder stack rather than an authored attribute that may not be applied.
fn bounds(path) {
    let record = query("QueryUsdPrim", #{ path: path, collision_bounds: true });
    if !query_ok(record) || record.collision_bounds == () { return (); }
    record.collision_bounds
}

fn size_of(b) {
    [b.max[0] - b.min[0], b.max[1] - b.min[1], b.max[2] - b.min[2]]
}

fn contains(outer, inner) {
    let ok = true;
    for i in 0..3 {
        ok = ok && inner.min[i] >= outer.min[i] - EPS && inner.max[i] <= outer.max[i] + EPS;
    }
    ok
}

fn battery_ok(spec) {
    let root = spec[0];
    let root_path = "/BatteryMountsTest/" + root;
    let path = root_path + "/Battery";
    let record = query("QueryUsdPrim", #{
        path: path, attrs: ["physics:mass", "info:sourceAsset"], children: true,
    });
    let battery = bounds(path + "/Body");
    let chassis = bounds(root_path + "/" + spec[2]);
    let panel = bounds(root_path + "/SolarPanel/PanelFrame");
    let cells = bounds(root_path + "/SolarPanel/PanelSurface");
    let solar = query("QueryUsdPrim", #{
        path: root_path + "/SolarPanel", attrs: ["parameters:area"],
    });
    let vessel = find_path(root_path);
    if !query_ok(record) || record.attrs == () || battery == () || chassis == ()
        || panel == () || cells == () || !query_ok(solar) || solar.attrs == ()
        || solar.attrs["parameters:area"] == () || vessel < 0 {
        return false;
    }
    let electrical_surface = get(vessel, "soc") != ()
        && get(vessel, "solar_power") != ();
    let inside_body = contains(chassis, battery);
    let solar_clear = panel.min[1] - battery.max[1] >= MIN_SOLAR_CLEARANCE;
    let cell_size = size_of(cells);
    let cell_area = cell_size[0] * cell_size[2];
    let area = solar.attrs["parameters:area"];
    let area_ok = (area - cell_area).abs() <= AREA_TOLERANCE * cell_area;
    let size_ok = true;
    let size = size_of(battery);
    for i in 0..3 { size_ok = size_ok && (size[i] - spec[1][i]).abs() <= EPS; }

    print("[battery] " + root + " size=" + size + " battery=" + battery.min + ".." + battery.max
        + " body=" + chassis.min + ".." + chassis.max + " panel_bottom=" + panel.min[1]
        + " inside=" + inside_body + " solar_clear=" + solar_clear
        + " area=" + area + " cell_area=" + cell_area
        + " electrical=" + electrical_surface);

    size_ok
        && record.attrs["physics:mass"] == 50.0
        && record.attrs["info:sourceAsset"] != ()
        && record.children.contains(path + "/Body")
        && inside_body && solar_clear && area_ok && electrical_surface
        && wheel_projection_ok(root_path, spec)
}

fn on_start(me, ctx) {
    this.elapsed = 0.0;
    this.done = false;
    this.cases = [
        // [rover, battery case size, chassis prim, wheels, radius, rest length, spring, damper]
        ["Skid", [1.2, 0.2, 2.0], "Chassis", 4, 0.4, 0.7, 6000.0, 1200.0],
        ["SixWheel", [1.2, 0.2, 2.0], "Chassis", 6, 0.4, 0.7, 6000.0, 1200.0],
        ["RockerBogie", [0.8, 0.3, 1.2], "Body", 6, 0.2625, 0.5, 12000.0, 2500.0],
        ["Rucheyok", [1.2, 0.2, 2.0], "Chassis", 4, 0.4, 0.0, 15000.0, 5000.0],
    ];
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.elapsed += dt();

    let failures = [];
    let ready = true;
    for spec in this.cases {
        let path = "/BatteryMountsTest/" + spec[0] + "/Battery";
        let record = query("QueryUsdPrim", #{ path: path });
        if !query_ok(record) {
            ready = false;
        }
    }
    if !ready {
        if this.elapsed >= WAIT_S {
            this.done = true;
            report_verdict(["composed battery prims were not queryable before the production stage became ready"],
                           "BATTERY MOUNTS", "BATTERY_MOUNTS");
        }
        return;
    }

    for spec in this.cases {
        failures.push(t_true(battery_ok(spec),
            "/BatteryMountsTest/" + spec[0]
                + " battery does not fit its body or clear the solar hardware, or its array area mismatches its cells"));
    }

    this.done = true;
    report_verdict(failures, "BATTERY MOUNTS", "BATTERY_MOUNTS");
}

fn on_stop(me, ctx) {
    if !this.done {
        this.done = true;
        report_verdict(["battery mount test stopped before composed geometry was observed"],
                       "BATTERY MOUNTS", "BATTERY_MOUNTS");
    }
}
