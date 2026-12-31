// @timing presentation
const TEST_NOT_RUN = "needs a recording with the path tracer, started with a frame and sample count";
//! Native render/capture gate. Run on a compatible standard-material scene.
//! Parameters: output_dir, frames, samples, camera_path.
const TEST_KIND = "graphics";

fn on_start(me, ctx) {
    cmd("StepSimulation", #{hold:true});
    let camera=find_path(ctx.camera_path);
    if camera==() {throw "The sample gate requires its authored camera";}
    cmd("ReleaseControlSource", #{source:camera});
    cmd("SetUserCamera", #{name:ctx.camera_path});
}

fn task(me, ctx) {
    import "lunco://scripting/lib/shots.rhai" as shots;
    let initial=-1;
    let observed=0;
    let expected=ctx.samples;
    let frames=ctx.frames;
    // The recorder renders where the window does: its status is requested and
    // answered on a later update.
    let receipt=#{id:(), status:()};
    let answered=|m| {
        if receipt.id==() {receipt.id=request_query("GetOfflineRecordingStatus", #{}); return false;}
        let answer=query_answer(receipt.id);
        if answer.status=="pending" {return false;}
        receipt.id=();
        if answer.ok!=true {throw "GetOfflineRecordingStatus failed: "+answer;}
        receipt.status=answer.data;
        true
    };
    seq([
        wait_until(|m| answered.call(m) && receipt.status.renderer_error==()
            && receipt.status.ui_presentation_ready),
        shots::shot(#{out:ctx.output_dir,idx:0,fps:60,frames:frames,frozen:true,
            begin:|m| {
                initial=clock_snapshot().sim_tick;
                print("PATH_TRACING_BASELINE "+initial);
            },
            frame:|m,f| {
                let clock=clock_snapshot();
                if clock.sim_tick != initial+f {throw "Accumulation advanced physics more than once per image";}
                print("PATH_TRACING_FRAME "+#{image:f,tick:clock.sim_tick}.to_string());
                observed+=1;
                shot_step();
            }}),
        wait_until(|m| answered.call(m)),
        check(|m| {
            let status=receipt.status;
            let pass=observed==frames && status.frame_index==frames
                && status.render_backend=="path_tracer" && status.samples_per_pixel==expected
                && status.last_capture_samples>=expected
                && status.last_capture_sim_tick==initial+frames;
            print(if pass {"PATH_TRACING_CAPTURE_PASS"} else {"PATH_TRACING_CAPTURE_FAIL "+status.to_string()});
            pass
        })
    ])
}
