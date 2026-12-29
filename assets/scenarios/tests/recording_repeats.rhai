// @timing presentation
// A take of a scene has the same pictures each time, however fast the computer is.
//
// The camera flies over streamed terrain, so each picture needs other tiles, and a
// card in its view shows the time that shaders read. The render gate records the
// scene twice, the second time on one processor core, and compares every picture.
// This script ends the take.
const TEST_KIND = "graphics";
const PICTURES = 12;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetOfflineRecordingStatus"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.request = ();
    this.done = false;
}

fn on_tick(me, ctx) {
    if this.done { return; }
    if this.request != () {
        let answer = query_answer(this.request);
        if answer.status == "pending" { return; }
        this.request = ();
        if answer.ok != true { throw "GetOfflineRecordingStatus failed: " + answer; }
        if answer.data.active && answer.data.frame_index.to_int() >= PICTURES {
            this.done = true;
            cmd("StopOfflineRecording", #{});
            report_verdict([t_true(true, "the take has its pictures")], "RECORDING REPEATS", "RECORDING_REPEATS");
            return;
        }
    }
    this.request = request_query("GetOfflineRecordingStatus", #{});
}
