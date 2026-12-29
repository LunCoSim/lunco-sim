// @timing presentation
// A lamp whose reach does not include the camera lights every picture of a take.
//
// The take has no length of its own: this script ends it, so app frames that draw
// nothing lie between its pictures. The light grid must keep its depth over them.
// The render gate reads the pictures: the middle of the wall is lit in each one,
// and its corner, which the lamp does not reach, is dark in each one.
const TEST_KIND = "graphics";
const PICTURES = 6;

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
            report_verdict([t_true(true, "the take has its pictures")], "LAMP BEYOND CAMERA", "LAMP_BEYOND_CAMERA");
            return;
        }
    }
    this.request = request_query("GetOfflineRecordingStatus", #{});
}
