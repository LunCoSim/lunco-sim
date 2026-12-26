// @timing presentation
// A script reads the outcome of its command after the window World has sent the
// simulation more commands than the simulation retains outcomes for. The window
// presents its scene camera on every frame the camera moves, so an authored
// moving camera supplies them. A script whose clock is held, as it is while a
// spawned model compiles, reads its outcome that late.
const TEST_KIND = "editor";
// `CommandResults` retains 1024 outcomes.
const PRESENTED_COMMANDS = 1200;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: [], required_inputs: [] }
}

fn on_start(me, ctx) {
    subscribe("cmd:PresentSceneCamera");
    this.presented = 0;
    this.done = false;
    set_camera("MovingCamera");
    play_animation();
    this.issued = cmd("SetTimeTransport", #{ playing: true });
}

fn on_event(me, evt, ctx) {
    if this.done || evt.name != "cmd:PresentSceneCamera" { return; }
    // The camera's 600 s of samples must outlast the frames counted here. The
    // runner's 64x would play them in 10 s of wall time.
    if clock_snapshot().transport_rate != 1.0 { cmd("SetTimeTransport", #{ playing: true, rate: 1.0 }); }
    this.presented += 1;
    if this.presented < PRESENTED_COMMANDS { return; }
    this.done = true;
    let result = command_result(this.issued.id);
    report_verdict([
        t_true(this.issued.status == "applied", "the command applied when it was issued: " + this.issued),
        t_true(result.status == "applied",
            "its outcome is still readable after " + this.presented + " window commands: " + result),
    ], "Command result retention", "COMMAND_RESULT_RETENTION");
}
