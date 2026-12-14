// @timing presentation
// A Twin script declares a dataset while it runs, as a windowed editor test.
//
// The Twin's Assets.toml declares `authored`. The script declares `tile` with
// Assets.toml fields: it appears in ListDatasets in the `runtime` group with
// a twin:// artifact address, and RequestDataset runs it through the real
// download path, which fails readably because `.invalid` names never resolve.
// Declaring it again replaces it. Redeclaring an authored key, the shared
// cache, output into the Twin folder, a malformed key and a field of the wrong
// type are each refused with a message that names the problem. A STAC item
// declared through `stac::declare_item` becomes a windowed dataset whose
// listing carries the `imagery` table that `imagery.rhai` selects by.
import "lunco://scripting/lib/stac.rhai" as stac;

const TEST_KIND = "editor";
const STAC_REPLY = `{"type": "FeatureCollection", "features": [{"type": "Feature",
  "id": "S2A_34TDR_20250512_0_L2A",
  "properties": {"datetime": "2025-05-12T09:40:39Z", "eo:cloud_cover": 8.0},
  "assets": {"red": {"href": "https://fixture.invalid/S2A_34TDR_20250512/B04.tif",
                     "raster:bands": [{"scale": 0.0001, "offset": -0.1}]}}}]}`;
const TIMEOUT_TICKS = 7200;
// Presentation frames this program waits before failing; the download fails
// only when name resolution gives up, which can take tens of seconds.
const WAIT_FRAMES = 30000;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ListDatasets"], required_inputs: [] }
}

fn dataset(key) {
    for entry in query("ListDatasets", #{}).datasets {
        if entry.key == key && entry.id.starts_with("twin/") && entry.name.starts_with("Runtime dataset") {
            return entry;
        }
    }
    ()
}

// Declare and keep the outcome: `accepted <id>` or `rejected <error>`.
fn declare(key, entry) {
    try {
        return "accepted " + declare_dataset(key, entry);
    } catch (error) {
        return "rejected " + error;
    }
}

fn tile(name, url) {
    #{ name: name, url: url, dest: "runtime/tile.tif", version: "1" }
}

fn on_start(me, ctx) {
    this.phase = "discover";
    this.waited = 0;
    this.checks = [];
}

fn finish(problem) {
    if problem != "" { this.checks.push(t_true(false, problem)); }
    this.phase = "done";
    report_verdict(this.checks, "RUNTIME DATASET", "RUNTIME_DATASET");
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    this.waited += 1;
    if this.waited > WAIT_FRAMES {
        this.finish("timed out in phase " + this.phase);
        return;
    }
    if this.phase == "discover" {
        if dataset("authored") == () { return; }
        let accepted = declare("tile", tile("Runtime dataset tile", "https://fixture.invalid/runtime_dataset/tile.tif"));
        let authored = declare("authored", tile("Runtime dataset clash", "https://fixture.invalid/x.tif"));
        let global = tile("Runtime dataset shared", "https://fixture.invalid/s.tif");
        global["shared"] = true;
        let twin_output = tile("Runtime dataset output", "https://fixture.invalid/o.tif");
        twin_output.process = #{ kind: "image", output: "maps/o.png", output_root: "twin" };
        let twin_written = declare("output", twin_output);
        let bad_key = declare("a/b", tile("Runtime dataset key", "https://fixture.invalid/k.tif"));
        let bad_field = declare("typed", #{ name: "Runtime dataset typed", url: 5 });
        this.checks += [
            t_true(accepted.starts_with("accepted twin/") && accepted.ends_with("/tile"),
                "a script declares a dataset and gets its id: " + accepted),
            t_true(authored.contains("dataset 'authored' is declared by the Twin's"),
                "an authored key cannot be redeclared: " + authored),
            t_true(declare("global", global).contains("not the shared cache"),
                "a runtime dataset cannot write to the shared cache"),
            t_true(twin_written.contains("output_root = \"cache\""),
                "a runtime dataset cannot write processed output into the Twin folder: " + twin_written),
            t_true(bad_key.contains("`a/b` is not a dataset key"), "a malformed key is refused: " + bad_key),
            t_true(bad_field.contains("dataset 'typed' is not an Assets.toml entry"),
                "a field of the wrong type is refused: " + bad_field),
        ];
        let area = #{ min_lat: 45.33, min_lon: 19.85, max_lat: 45.36, max_lon: 19.90 };
        let item = stac::items(STAC_REPLY)[0];
        let stac_ids = stac::declare_item(item, #{ B04: "red" }, area);
        let band = ();
        for row in query("ListDatasets", #{}).datasets {
            if row.id == stac_ids.B04 { band = row; }
        }
        this.checks.push(t_true(band != () && band.group == "runtime"
                && band.metadata.imagery.band == "B04"
                && band.metadata.imagery.reflectance_scale == 0.0001
                && band.metadata.imagery.cloud_cover == 8.0,
            "a STAC band is declared with its imagery table: " + band));
        if !accepted.starts_with("accepted ") { this.finish(""); return; }
        let entry = dataset("tile");
        if entry == () { this.finish("the declared dataset is not listed"); return; }
        this.id = entry.id;
        this.checks += [
            t_true(entry.group == "runtime", "the declared dataset is in the runtime group: " + entry.group),
            t_true(entry.state.kind == "missing", "the declared dataset starts missing: " + entry.state.kind),
            t_true(entry.artifact_uri.starts_with("twin://") && entry.artifact_uri.ends_with("runtime/tile.tif"),
                "the artifact has a twin:// address: " + entry.artifact_uri),
        ];
        let request = cmd("RequestDataset", #{ id: this.id });
        this.checks.push(t_true(request.status != "error", "RequestDataset accepts the runtime dataset: " + request));
        this.phase = "download";
        return;
    }
    if this.phase == "download" {
        let entry = dataset("tile");
        if entry == () { this.finish("the declared dataset disappeared"); return; }
        if entry.state.kind != "failed" && entry.state.kind != "installed" { return; }
        this.checks.push(t_true(entry.state.kind == "failed" && entry.state.error != "",
            "the download runs and its failure is readable: " + entry.state));
        let again = declare("tile", tile("Runtime dataset tile v2", "https://fixture.invalid/runtime_dataset/tile2.tif"));
        let replaced = dataset("tile");
        this.checks += [
            t_true(again == "accepted " + this.id, "declaring the key again keeps its id: " + again),
            t_true(replaced != () && replaced.name == "Runtime dataset tile v2" && replaced.state.kind == "missing",
                "declaring the key again replaces the dataset: " + replaced),
        ];
        this.finish("");
    }
}
