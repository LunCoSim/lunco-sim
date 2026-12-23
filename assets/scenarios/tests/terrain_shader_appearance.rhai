// The image and the production render diagnostics are the graphics verdict.
// The camera is authored in USD so near/middle/far coverage is stable and this
// scenario also enables the native depth, normal, and motion-vector passes.
const TEST_KIND = "graphics";
// Real seconds in which no part of the terrain moves before the wait fails.
const STALL_S = 60.0;
const CAMERA = "/TerrainShaderAppearance/TerrainCamera";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [find_path(CAMERA)], entity_writes: [find_path(CAMERA)],
       query_reads: ["TerrainLodStatus"], required_inputs: [] }
}

fn nonzero_u64(value) { value.to_string() != "0" }
fn zero_u64(value) { value.to_string() == "0" }

fn on_start(me, ctx) {
    this.wait = ();
    this.done = false;
    let camera = find_path(CAMERA);
    report_verdict([
        t_true(add(camera, "DepthPrepass"), "could not enable native depth prepass"),
        t_true(add(camera, "NormalPrepass"), "could not enable native normal prepass"),
        t_true(add(camera, "MotionVectorPrepass"), "could not enable native motion prepass"),
    ], "TERRAIN PREPASS VARIANTS", "TERRAIN_PREPASS_VARIANTS");
    notify_kind("Terrain shader appearance: capturing settled near/middle/far relief.", "info");
}

fn on_tick(me, ctx) {
    if this.done { return; }
    let status = query("TerrainLodStatus", #{});
    let stream = ();
    let status_ok = status != () && status.stream != ();
    if status_ok { stream = status.stream; }
    let active = status_ok
        && status.viewport_camera != ()
        && nonzero_u64(stream.wanted)
        && nonzero_u64(stream.focus_wanted);
    let settled = active
        && zero_u64(stream.pending)
        && stream.resident == stream.wanted
        && stream.focus_resident == stream.focus_wanted;

    this.wait = t_progress(this.wait, if status_ok {
        #{ camera: status.viewport_camera, wanted: stream.wanted, resident: stream.resident,
           pending: stream.pending, failed: stream.failed,
           focus_wanted: stream.focus_wanted, focus_resident: stream.focus_resident }
    } else { "no terrain status" });

    if settled {
        this.done = true;
        report_verdict([
            t_true(active, "terrain has an active visual camera demand"),
            t_true(zero_u64(stream.pending), "terrain visual preparation remains pending"),
            t_true(stream.resident == stream.wanted,
                "the selected terrain cover is not fully resident"),
            t_true(stream.focus_resident == stream.focus_wanted,
                "the focused terrain cover is not fully resident"),
        ], "TERRAIN LOD STREAM", "TERRAIN_LOD_STREAM");
        return;
    }

    if this.wait.stalled_s >= STALL_S {
        this.done = true;
        print("terrain stopped loading at " + this.wait.state);
        report_verdict([
            t_true(status_ok, "TerrainLodStatus did not return stream state"),
            t_true(active, "terrain did not publish an active visual camera demand"),
            t_true(status_ok && zero_u64(stream.pending),
                "terrain visual preparation did not settle"),
            t_true(status_ok && stream.resident == stream.wanted,
                "the selected terrain cover is not fully resident"),
            t_true(status_ok && stream.focus_resident == stream.focus_wanted,
                "the focused terrain cover is not fully resident"),
        ], "TERRAIN LOD STREAM", "TERRAIN_LOD_STREAM");
    }
}

fn on_stop(me, ctx) {
    if !this.done {
        this.done = true;
        report_verdict(["terrain LOD stream stopped before reaching its selected cover"],
            "TERRAIN LOD STREAM", "TERRAIN_LOD_STREAM");
    }
}
