// @timing presentation
// RunScenarioAsset with the mounted file_formats Twin owner and /FileFormats as target.
import "lunco://scripting/lib/geojson.rhai" as geojson;
import "lunco://scripting/lib/field_heatmap.rhai" as heat;
const TEST_KIND = "editor";
const GROUP = "field-heatmap";

fn simulation_dependencies(me, ctx) {
    #{modelica_entities: [], entity_reads: [me], entity_writes: [],
      query_reads: ["QueryUsdPrim", "QueryRuntimeObjects"], required_inputs: []}
}

fn rejects(action, reason) {
    try { action.call(); } catch (error) { return error.to_string().contains(reason); }
    false
}

fn has_color(id, expected) {
    let rgb = t_pbr_base_color(id.to_int());
    rgb != () && [0, 1, 2].all(|i| abs(rgb[i] - expected[i]) < 0.00001)
}

fn on_start(me, ctx) {
    this.group = #{doc_id: query("QueryUsdPrim", #{source_entity_id: me,
        path: "/FileFormats", position: false}).doc_id, group: GROUP};
    this.file = twin_read("data/field.geojson");
    this.phase = "read";
    this.deadline = clock_snapshot().wall_elapsed_s + 20.0;
    this.checks = [];
    this.pending = ();
}

fn replace(objects) {
    this.pending = cmd("ReplaceRuntimeObjects", this.group + #{objects: objects});
}

fn check_concavity() {
    // At z = 1.5 and 2.5 a row crosses two separate arms of the same field.
    let ring = [[0.0,0.0,0.0], [3.0,0.0,0.0], [3.0,0.0,3.0], [2.0,0.0,3.0],
                [2.0,0.0,1.0], [1.0,0.0,1.0], [1.0,0.0,3.0], [0.0,0.0,3.0], [0.0,0.0,0.0]];
    let field = #{type: "Polygon", points: [ring]};
    let cells = heat::grid(field, 1.0, 0.0).centers;
    t_true(cells.len() == 7 && cells.contains("x0_z1") && cells.contains("x2_z1")
        && !cells.contains("x1_z1") && !cells.contains("x1_z2"), "a concave row preserves both spans")
}

fn prepare(text) {
    let field = geojson::to_site(geojson::features(text)[0].geometry);
    let g = heat::grid(field, 50.0, 0.25);
    // The WGS84 polygon spans site x ≈ 78..313 and z ≈ -334..-111 m.
    // One of the 4 × 5 centres, (125, -175), lies inside its hole.
    this.checks += [
        check_concavity(),
        t_true(g.centers.len() == 19 && !g.centers.contains("x2_z-4"), "the hole stays empty"),
        t_true(heat::grid(field, 40.0, 0.25).centers.len() == 28, "cell size changes coverage"),
        t_true(rejects(|| heat::grid(field, 0.0, 0.25), "cell size"), "zero cell size rejected"),
        t_true(rejects(|| heat::grid(field, 1.0, 0.25), "256 cells"), "oversize grid rejected")
    ];
    let samples = #{};
    for key in g.centers.keys() { samples[key] = #{value: 10, source: "modeled"}; }
    samples["x3_z-7"] = #{value: 20, source: "measured"};
    samples["x4_z-7"].value = 40;
    let frame = heat::frame(g, samples, "Moisture (%)", 20, 40);
    this.grid = g;
    this.samples = samples;
    this.legend = frame.legend;
    this.replace(frame.objects);
}

fn check_cells() {
    let live = query("QueryRuntimeObjects", this.group);
    let ids = live.entities;
    let first = world_pos(ids["x2_z-7"].to_int());
    let marker = "x3_z-7_measured";
    let p = world_pos(ids[marker].to_int());
    this.checks += [
        t_true(ids.len() == 20 && !ids.contains("x2_z-4"), "19 tiles and one source marker"),
        t_true(first == [125.0, 0.25, -325.0] && live.sizes["x2_z-7"] == [50.0, 0.1, 50.0],
            "tile at the georeferenced centre with the chosen width"),
        t_true(has_color(ids["x2_z-7"], [0.04, 0.12, 0.80]), "blue below the low threshold"),
        t_true(has_color(ids["x3_z-7"], [0.0, 0.52, 0.35]), "teal at the low threshold"),
        t_true(has_color(ids["x4_z-7"], [1.0, 0.62, 0.02]), "gold at the high threshold"),
        t_true(has_color(ids[marker], [1.0, 1.0, 1.0]) && live.sizes[marker][0] == 12.5 &&
            p[0] == 175.0 && p[1] > first[1] && p[2] == first[2], "measurement has a raised white square")
    ];
    let g = this.grid;
    let bad = this.samples;
    this.checks.push(t_true(rejects(|| heat::frame(g, bad, "%", 20, 20), "increasing"),
        "coincident thresholds rejected"));
    bad["x3_z-7"].value = ();
    this.checks.push(t_true(rejects(|| heat::frame(g, bad, "%", 20, 40), "invalid value"),
        "empty sensor reading rejected"));
    bad["x3_z-7"] = #{value: 20, source: "unknown"};
    this.checks.push(t_true(rejects(|| heat::frame(g, bad, "%", 20, 40), "invalid source"),
        "unknown origin cannot become modeled"));
    bad.remove("x3_z-7");
    this.checks.push(t_true(rejects(|| heat::frame(g, bad, "%", 20, 40), "one sample"),
        "a missing value cannot become zero"));
    this.pending = hint(GROUP, this.legend);
}

fn legend_visible(cards) {
    let labels = ["Moisture (%)", "Blue < 20", "Teal 20 to < 40", "Gold ≥ 40",
        "Plain = modeled", "White square = measured"];
    for card in cards {
        if card.hud == GROUP && card.visible && card.collapsed == false { return labels.all(|label| card.hint.contains(label)); }
    }
    false
}

fn advance() {
    let data = ();
    if this.pending != () {
        let r = this.pending;
        if r.status == "pending" { r = command_result(r.id); }
        if r.status == "pending" { return; }
        if r.ok != true { throw r.to_string(); }
        this.pending = ();
        data = r.data;
    }
    switch this.phase {
        "read" => {
            let file = twin_read_result(this.file);
            if file == () { return; }
            if !file.ok { throw file.error; }
            this.prepare(file.text);
            this.phase = "cells";
        }
        "cells" => { this.check_cells(); this.phase = "inspect"; }
        "inspect" => { this.pending = cmd("InspectGuidedHud", #{}); this.phase = "legend"; }
        "legend" => {
            this.checks.push(t_true(legend_visible(data.cards), "legend shows units, thresholds and sources"));
            this.samples["x3_z-7"] = #{value: 42, source: "modeled"};
            let frame = heat::frame(this.grid, this.samples, "Moisture (%)", 20, 40);
            this.replace(frame.objects);
            this.phase = "updated";
        }
        "updated" => {
            let ids = query("QueryRuntimeObjects", this.group).entities;
            this.checks.push(t_true(ids.len() == 19 && !ids.contains("x3_z-7_measured")
                && has_color(ids["x3_z-7"], [1.0, 0.62, 0.02]), "refresh replaces color and removes stale marker"));
            this.replace([]);
            this.phase = "clear";
        }
        "clear" => {
            this.checks.push(t_true(query("QueryRuntimeObjects", this.group).entities.is_empty(), "group retired"));
            this.pending = clear_hint(GROUP);
            this.phase = "retired";
        }
        "retired" => { this.pending = cmd("InspectGuidedHud", #{}); this.phase = "finish"; }
        "finish" => {
            this.checks.push(t_true(!data.cards.some(|c| c.hud == GROUP && c.visible), "legend retired"));
            this.phase = "done";
        }
    }
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    try {
        if clock_snapshot().wall_elapsed_s > this.deadline { throw "timeout"; }
        this.advance();
    } catch (error) {
        this.checks.push(this.phase + ": " + error);
        this.phase = "done";
    }
    if this.phase == "done" { report_verdict(this.checks, "FIELD HEATMAP", "FIELD_HEATMAP"); }
}
