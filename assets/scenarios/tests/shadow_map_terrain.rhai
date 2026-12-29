// @timing presentation
// A shadow map with streamed ground in it is kept while the ground keeps its shape.
//
// The shape of a ground tile follows the distance to the camera, but only between two
// distances. While the camera stands still, the renderer must keep the map of the
// lamp and those of the Sun. The negative case is a camera that flies over the ground:
// tiles change their shape, so maps must be drawn. After it stops, all are kept again.
const TEST_KIND = "editor";

const CAMERA = "/ShadowMapTerrain/Camera";
const FLIES_M = 300.0;
const FLYING_READS = 60;
const FLIGHT_TICKS = 600;
const REST_FRAMES = 30;
const STILL_READS = 5;
const MAX_FRAMES = 2400;
// The cascades of the Sun and the map of the lamp.
const LEAST_MAPS = 2;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: ["RenderInventory", "TerrainStreamingStatus"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.checks = [];
    this.frames = 0;
    this.most = 0;
    this.ticks = 0;
    this.enter("load");
}

fn check(ok, message) { this.checks.push(t_true(ok, message)); }

fn enter(phase) {
    this.phase = phase;
    this.since = this.frames;
    this.reads = [];
}

fn finish(problem) {
    if this.phase == "done" { return; }
    if problem != "" { this.check(false, problem); }
    this.phase = "done";
    report_verdict(this.checks, "SHADOW MAP TERRAIN", "SHADOW_MAP_TERRAIN");
}

fn stand(share) {
    let at = [FLIES_M * share, -1800.0, 270.0 - FLIES_M * share];
    let r = cmd("MoveEntity", #{ entity_id: find(CAMERA), translation: at });
    if !r.ok { this.finish("MoveEntity refused: " + r.error); }
}

// All maps are kept in several reads in a row.
fn all_kept(work) {
    if work.drawn == 0 && work.kept >= LEAST_MAPS { this.reads.push(work.kept); } else { this.reads = []; }
    this.reads.len >= STILL_READS
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    // The camera flies to and fro on every tick, whether or not a read has been
    // answered, so that every picture of the flight shows it in another place.
    if this.phase == "fly" {
        this.ticks += 1;
        let share = (this.ticks % FLIGHT_TICKS).to_float() / FLIGHT_TICKS.to_float();
        this.stand(1.0 - abs(2.0 * share - 1.0));
    }
    let answer = this.window_query("work", "RenderInventory", #{ group_limit: 1 });
    if answer == () { return; }
    this.frames += 1;
    let work = #{ drawn: answer.shadow_maps.drawn.to_int(), kept: answer.shadow_maps.kept.to_int() };
    if this.frames > MAX_FRAMES {
        this.finish("maps are still drawn in phase " + this.phase + ": " + work.drawn + " drawn, " + work.kept + " kept");
        return;
    }
    if this.phase == "load" {
        if this.frames < REST_FRAMES || answer.lights.spot.shadows.to_int() != 1 || !this.all_kept(work) { return; }
        this.check(true, "the ground stands still, so all maps are kept: " + work.kept);
        this.enter("fly");
        return;
    }
    if this.phase == "fly" {
        this.most = max(this.most, work.drawn);
        if this.frames - this.since < FLYING_READS { return; }
        this.check(this.most == work.drawn + work.kept, "the camera flies, so all maps are drawn, the lamp's too: " + this.most + " at once");
        this.enter("rest");
        return;
    }
    if this.phase == "rest" && this.all_kept(work) {
        this.check(true, "the camera stands again, so all maps are kept: " + work.kept);
        this.finish("");
    }
}
