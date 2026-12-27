// `ExportScene`: one scene of a Twin as an archive other USD tools can open.
//
// `scenes/station.usda` names files of the engine library and of its Twin, in a
// reference, a payload, both variants, a texture and an array: all of them must
// be in the archive. `scenes/incomplete.usda` names a layer and a picture that
// do not exist: the archive is written and both are named. A scene that does
// not exist fails. The paths written into the layers are checked by the Rust
// tests of `lunco-usd-compose`, since no script can read a zip archive.
const TEST_KIND = "headless";
// Ticks run faster than the I/O worker that packs, so this only ends a test
// whose answer never comes.
const TIMEOUT_TICKS = 20000;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ReadActiveWorkspace"], required_inputs: [] }
}

fn export_to(root, scene, name) {
    cmd("ExportScene", #{ scene: scene, path: root + "/.lunco/export/" + name, replace: true })
}

fn on_start(me, ctx) {
    this.ticks = 0;
    this.done = false;
    this.exports = #{};
    this.warning = ();
    this.failed = ();
    subscribe("scene.exported");
    subscribe("SCENE_EXPORT_INCOMPLETE");
    subscribe("SCENE_EXPORT_FAILED");
    let root = query("ReadActiveWorkspace", #{}).root;
    this.outside = export_to(root, "../station.usda", "outside.zip");
    this.not_usd = export_to(root, "notes/a.txt", "not_usd.zip");
    this.not_zip = export_to(root, "scenes/station.usda", "station.txt");
    export_to(root, "scenes/station.usda", "station.zip");
    export_to(root, "scenes/incomplete.usda", "incomplete.zip");
    export_to(root, "scenes/no_such_scene.usda", "no_such_scene.zip");
}

fn on_event(me, evt, ctx) {
    if evt.name == "scene.exported" { this.exports[evt.value.scene] = evt.value; }
    if evt.name == "SCENE_EXPORT_INCOMPLETE" { this.warning = evt.value; }
    if evt.name == "SCENE_EXPORT_FAILED" { this.failed = evt.value; }
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.ticks += 1;
    let finished = this.exports.len() == 2 && this.warning != () && this.failed != ();
    if !finished && this.ticks < TIMEOUT_TICKS { return; }
    this.done = true;

    let station = this.exports["station/scenes/station.usda"];
    let incomplete = this.exports["incomplete/scenes/incomplete.usda"];
    let checks = [
        t_true(this.outside.ok == false, "a scene outside the Twin is refused: " + this.outside),
        t_true(this.not_usd.ok == false, "a file that is no USD layer is refused: " + this.not_usd),
        t_true(this.not_zip.ok == false, "a non-zip path is refused: " + this.not_zip),
        t_true(station != (), "the complete scene is exported: " + this.exports),
        t_true(incomplete != (), "the scene with missing files is exported: " + this.exports),
        t_true(("" + this.failed).contains("no_such_scene.usda"),
            "a scene that does not exist fails: " + this.failed),
    ];
    if station != () {
        checks.push(t_true(station.unresolved.len() == 0,
            "nothing is missing: " + station.unresolved));
        for file in [
            "scenes/station.usda", "parts/short_mast.usda", "parts/tall_mast.usda",
            "notes/a.txt", "notes/b.txt", "lunco/lighting/sun.usda",
            "lunco/components/mobility/wheel.usda",
            "lunco/components/mobility/tires/regolith.usda",
            "lunco/components/mobility/tires/bald.usda",
            "lunco/shaders/wheel.wesl", "lunco/textures/tests/shadow_cache_grid.png",
        ] {
            checks.push(t_true(station.included.contains("station/" + file),
                file + " is in the archive: " + station.included));
        }
    }
    if incomplete != () {
        checks.push(t_true(incomplete.included.contains("incomplete/parts/short_mast.usda"),
            "the files that exist are in the archive: " + incomplete.included));
        checks.push(t_true(incomplete.unresolved.len() == 2,
            "exactly the two missing files are listed: " + incomplete.unresolved));
        for name in ["no_such_part.usda", "no_such_picture.png"] {
            checks.push(t_true(("" + incomplete.unresolved).contains(name),
                name + " is listed: " + incomplete.unresolved));
            checks.push(t_true(("" + this.warning).contains(name),
                name + " is named in the warning: " + this.warning));
        }
    }
    report_verdict(checks, "SCENE EXPORT", "SCENE_EXPORT");
}
