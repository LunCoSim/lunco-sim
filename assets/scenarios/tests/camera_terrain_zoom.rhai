// @timing presentation
// A longer lens asks for finer ground from the same place, and leaves the
// colliders alone.
import "lunco://scripting/tools/assembly_edit.rhai" as assembly_edit;
import "lunco://scripting/tests/lib/terrain_camera.rhai" as terrain_camera;
const TEST_SCENE = "scenes/tests/camera_zoom_terrain.usda";
const AVATAR = "/CameraZoomTerrain/Avatar";
const LONG_LENS_MM = "1500.0";
const SETTLE_S = 60.0;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: ["ListOpenDocuments", "TerrainContacts"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.checks = [];
    this.phase = "wide";
    this.started = clock_snapshot().wall_elapsed_s;
}

fn colliders() {
    let rows = [];
    for row in query("TerrainContacts", #{}).tiles {
        rows.push([row.depth, row.x, row.z, row.resolution, row.min_wavelength_m, row.ready]);
    }
    rows
}

fn finish() {
    this.phase = "done";
    report_verdict(this.checks, "CAMERA TERRAIN ZOOM", "CAMERA_TERRAIN_ZOOM");
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    let elapsed = clock_snapshot().wall_elapsed_s - this.started;
    if elapsed > SETTLE_S {
        this.checks.push(t_true(false, "the " + this.phase + " view settles within " + SETTLE_S + " s"));
        this.finish();
        return;
    }
    let status = this.window_query("terrain", "TerrainLodStatus", #{});
    if status == () { return; }
    let cover = terrain_camera::main_cover(status, status.viewport_camera, ());
    if !terrain_camera::settled(status, cover) { return; }
    let support = colliders();
    if this.phase == "wide" {
        if support.is_empty() { return; }
        this.wide = cover;
        this.support = support;
        let avatar = find_path(AVATAR);
        let edit = cmd("ApplyUsdOp", #{ doc_id: assembly_edit::document_for_entity(avatar), op: #{ SetAttribute: #{
            edit_target: "@root@", path: AVATAR, name: "focalLength", type_name: "float", value: LONG_LENS_MM } } });
        if cmd_refused(edit) { throw "the lens edit was refused: " + edit; }
        this.phase = "long";
        this.started = clock_snapshot().wall_elapsed_s;
        return;
    }
    // The cover of the old lens stays settled until the new lens arrives.
    if cover.spacing_m == this.wide.spacing_m && elapsed < SETTLE_S / 2.0 { return; }
    let same_support = support.len() == this.support.len();
    for row in support { same_support = same_support && this.support.contains(row); }
    this.checks += [
        t_true(terrain_camera::distance(cover.position_local_m, this.wide.position_local_m) < 0.000001,
            "the camera does not move when the lens changes"),
        t_true(cover.clearance_m > 900.0, "the camera is far above the ground: " + cover.clearance_m + " m"),
        t_true(cover.spacing_m < this.wide.spacing_m * 0.5,
            "the long lens draws finer ground: " + cover.spacing_m + " of " + this.wide.spacing_m + " m"),
        t_true(cover.depth > this.wide.depth, "the long lens reaches a deeper tile"),
        t_true(cover.budget_refused == 0, "the long view fits its budget"),
        t_true(same_support, "the colliders stay as they were"),
        t_true(!cover.presentation_pending && status.stream.presentation_pending == 0,
            "the new cover is drawn without waiting for the camera")];
    this.finish();
}
