// @timing presentation
// A film shows the scene alone. The Twin's panel is in the window before a take
// from it, not while the take is active, and again after it.
const TEST_KIND = "editor";

const SURFACE = "take-panel";
const CONTROL = "take-ready";
const OUTPUT = "target/recording-scene-alone";
// Pictures of the take before the panel is looked for.
const PICTURES = 3;
const TIMEOUT_S = 90.0;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetReadiness"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.started = clock_snapshot().wall_elapsed_s;
    this.checks = [];
    this.phase = "ready";
}

fn finish(problem) {
    if this.phase == "done" { return; }
    if problem != "" { this.checks.push(t_true(false, problem)); }
    this.phase = "done";
    report_verdict(this.checks, "RECORDING SCENE ALONE", "RECORDING_SCENE_ALONE");
}

// A window command's data, or () while it is pending.
fn ask(name, params) {
    let result = this.window_command(name, name, params);
    if result == () { return (); }
    if result.ok != true { this.finish(name + " failed: " + result.error); return (); }
    result
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    if clock_snapshot().wall_elapsed_s - this.started > TIMEOUT_S {
        this.finish("timed out in phase " + this.phase);
        return;
    }
    switch this.phase {
        "ready" => {
            if query("GetReadiness").ready == true { this.phase = "open"; }
        }
        "open" => {
            if this.ask("SetRuntimeUiValues", #{ namespace: SURFACE, values: #{ caption: #{ Text: "Ready" } } }) != () {
                this.phase = "before";
            }
        }
        "before" => {
            let view = this.ask("InspectRuntimeUiNodes", #{ surface: SURFACE });
            if view != () && ui_shown(view.data, CONTROL) { this.phase = "start"; }
        }
        "start" => {
            if this.ask("StartOfflineRecording", #{ output_dir: OUTPUT, fps: 30 }) != () { this.phase = "take"; }
        }
        "take" => {
            let status = this.window_query("take", "GetOfflineRecordingStatus", #{});
            if status == () || !status.active || status.frame_index < PICTURES { return; }
            this.phase = "during";
        }
        "during" => {
            let view = this.ask("InspectRuntimeUiNodes", #{ surface: SURFACE });
            if view == () { return; }
            this.checks.push(t_true(!ui_shown(view.data, CONTROL), "the panel is not in a take's picture"));
            this.phase = "stop";
        }
        "stop" => {
            if this.ask("StopOfflineRecording", #{}) != () { this.phase = "after"; }
        }
        "after" => {
            let view = this.ask("InspectRuntimeUiNodes", #{ surface: SURFACE });
            if view == () || !ui_shown(view.data, CONTROL) { return; }
            this.checks.push(t_true(true, "the panel is back in the window after the take"));
            this.finish("");
        }
    }
}

fn on_stop(me, ctx) {
    this.finish("stopped in phase " + this.phase);
}
