// Native mesh identity is reflected by the production visual owner.
// Equal authored headlight parts must share geometry; unlike dimensions must
// remain distinct even when the parts use the same primitive type. A part that
// is authored as a `Mesh` has one asset on every wheel and every rover.
const TEST_KIND = "render-contract";
const WAIT_S = 30.0;
fn rovers() {
    ["Ackermann_Physical_1", "Ackermann_Raycast_1", "Skid_Physical_1",
    "Skid_Raycast_1", "Skid_Raycast_2", "Skid_Battery_Thermal_1"]
}

// Each row holds the copies of one authored `Mesh`.
fn authored_copies() {
    let rows = [];
    for part in ["Hub/Carrier", "Hub/BeadAndFlange"] {
        let row = [];
        for rover in ["Skid_Raycast_1", "Skid_Raycast_2"] {
            for side in ["RL", "RR"] {
                row.push("/SandboxScene/" + rover + "/Suspension_" + side + "/Wheel_" + side
                    + "/Render/" + part);
            }
        }
        rows.push(row);
    }
    rows
}

fn simulation_dependencies(me, ctx) {
    let reads = [];
    for row in authored_copies() {
        for path in row { reads.push(find_path(path)); }
    }
    for rover in rovers() {
        for side in ["L", "R"] {
            for part in ["Lens", "Casing"] {
                reads.push(find_path("/SandboxScene/" + rover + "/Headlight_" + side + "/" + part));
            }
        }
    }
    #{ modelica_entities: [], entity_reads: reads, entity_writes: [],
       query_reads: ["QueryUsdPrim"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.elapsed = 0.0;
    this.done = false;
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.elapsed += dt();
    let rows = [];
    for rover in rovers() {
        let base = "/SandboxScene/" + rover + "/Headlight_";
        let row = [];
        for path in [base + "L/Lens", base + "R/Lens", base + "L/Casing", base + "R/Casing"] {
            let entity = find_path(path);
            let mesh = if entity == () { () } else { get(entity, "Mesh3d") };
            if mesh == () && this.elapsed < WAIT_S { return; }
            row.push(#{ path: path, entity: entity, mesh: mesh });
        }
        rows.push(row);
    }
    let authored = [];
    for paths in authored_copies() {
        let row = [];
        for path in paths {
            let entity = find_path(path);
            let mesh = if entity == () { () } else { get(entity, "Mesh3d") };
            if mesh == () && this.elapsed < WAIT_S { return; }
            row.push(#{ path: path, entity: entity, mesh: mesh });
        }
        authored.push(row);
    }
    let failures = [];
    for row in authored {
        for part in row {
            failures.push(t_true(part.mesh != () && part.mesh == row[0].mesh,
                part.path + " did not share the mesh of " + row[0].path));
            failures.push(t_true(part.entity != () && get(part.entity, "SharedMeshAsset") != (),
                part.path + " shared mesh ownership is missing"));
        }
    }
    failures.push(t_true(authored[0][0].mesh != authored[1][0].mesh,
        "unlike authored meshes were aliased"));
    for row in rows {
        failures.push(t_true(row[0].mesh != () && row[0].mesh == row[1].mesh,
            row[0].path + " equal lenses did not share a native mesh"));
        failures.push(t_true(row[2].mesh != () && row[2].mesh == row[3].mesh,
            row[2].path + " equal casings did not share a native mesh"));
        let lens = query("QueryUsdPrim", #{ path: row[0].path, attrs: ["radius", "height"] });
        let casing = query("QueryUsdPrim", #{ path: row[2].path, attrs: ["radius", "height"] });
        failures.push(t_true(lens != () && lens.ok != false && casing != () && casing.ok != false
            && lens.attrs != casing.attrs && row[0].mesh != () && row[2].mesh != ()
            && row[0].mesh != row[2].mesh,
            row[0].path + " unlike authored dimensions were aliased"));
        for part in row {
            failures.push(t_true(part.entity != () && get(part.entity, "SharedMeshAsset") != (),
                part.path + " shared mesh ownership is missing"));
        }
    }
    report_verdict(failures, "PRIMITIVE MESH SHARING", "PRIMITIVE_MESH_SHARING");
    this.done = true;
}
