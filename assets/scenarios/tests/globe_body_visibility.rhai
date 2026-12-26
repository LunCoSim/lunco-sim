// @timing presentation
// Hiding a celestial body's prim hides its globe, and showing it brings the
// globe back.
//
// The camera stands 20 km over the Earth and does not move, and the simulation
// is held, so the visibility of the prim is all that changes. The globe is
// drawn by tiles on the body's surface grid and not under the prim, so the
// tiles are counted: the render inventory groups each mesh under its parent.
//
// A cube in front of the camera stays visible throughout. It is the control
// that the view is still drawn when no tile is.
const TEST_KIND = "render-contract";

const BODY = "/World/SolarSystem/Earth";
const TILE_PARENT = "Earth Surface Grid";
const CONTROL_PARENT = "ControlGroup";
const GROUP_LIMIT = 10000;
const SETTLE_S = 3.0;
const HIDDEN_FRAMES = 30;
const PHASE_S = 30.0;
const LOADING_S = 300.0;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetReadiness", "RenderInventory"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.checks = [];
    this.advance("settle");
    this.steady = this.since;
}

fn advance(phase) {
    this.phase = phase;
    this.since = clock_snapshot().wall_elapsed_s;
    this.hidden_frames = 0;
}

fn finish(problem) {
    if this.phase == "done" { return; }
    if problem != "" { this.checks.push(t_true(false, problem)); }
    this.phase = "done";
    report_verdict(this.checks, "GLOBE BODY VISIBILITY", "GLOBE_BODY_VISIBILITY");
}

// The resident and the visible meshes whose parent is named so.
fn count_group(inventory, parent) {
    let count = #{ meshes: 0, visible: 0 };
    for group in inventory.mesh_groups {
        if group.name.contains(parent) {
            count.meshes += group.meshes.to_int();
            count.visible += group.visible.to_int();
        }
    }
    count
}

fn show_body(visible) {
    let result = cmd("SetSceneView", #{ batches: [#{ target: find_path(BODY),
        writes: [#{ property: "visibility", value: #{ Bool: #{ value: visible } } }] }] });
    if result.status != "applied" { this.finish("the visibility was not written: " + result); }
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    let now = clock_snapshot().wall_elapsed_s;
    let waited = now - this.since;
    if this.phase == "settle" && waited > LOADING_S {
        this.finish("no steady globe within " + LOADING_S + " s: " + query("GetReadiness"));
        return;
    }
    let inventory = this.window_query("inventory", "RenderInventory",
        #{ group_depth: 1, group_limit: GROUP_LIMIT });
    if inventory == () { return; }
    if inventory.ok == false { this.finish("RenderInventory failed: " + inventory); return; }
    let tiles = count_group(inventory, TILE_PARENT);
    let control = count_group(inventory, CONTROL_PARENT);

    if this.phase == "settle" {
        if find_path(BODY) < 0 || query("GetReadiness").ready != true
            || tiles.visible == 0 || control.visible == 0 { this.steady = now; return; }
        if now - this.steady < SETTLE_S { return; }
        let held = cmd("StepSimulation", #{ hold: true });
        if held.ok != true { this.finish("the simulation was not held: " + held); return; }
        print("globe shown: " + tiles + ", control " + control);
        this.show_body(false);
        if this.phase != "done" { this.advance("hidden"); }
        return;
    }
    if this.phase == "hidden" {
        this.hidden_frames = if tiles.visible == 0 { this.hidden_frames + 1 } else { 0 };
        if this.hidden_frames < HIDDEN_FRAMES && waited < PHASE_S { return; }
        print("globe hidden: " + tiles + ", control " + control);
        this.checks.push(t_true(tiles.visible == 0,
            "tiles are drawn while the body is hidden: " + tiles));
        this.checks.push(t_true(control.visible > 0,
            "the view draws nothing while the body is hidden, so the tile count proves nothing"));
        this.show_body(true);
        if this.phase != "done" { this.advance("shown again"); }
        return;
    }
    if tiles.visible == 0 && waited < PHASE_S { return; }
    print("globe shown again: " + tiles + ", control " + control);
    this.checks.push(t_true(tiles.visible > 0,
        "no tile is drawn after the body is shown again: " + tiles));
    this.finish("");
}

fn on_stop(me, ctx) {
    this.finish("stopped in phase " + this.phase);
}
