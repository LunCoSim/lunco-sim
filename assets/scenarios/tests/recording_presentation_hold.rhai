// @timing presentation
// Production gate: while a recorder holds a simulated instant, a presentation
// script's `on_tick` and task tree run once for that instant, however many frames the
// picture takes. A picture of many samples and a picture of one then see the
// same script steps. The script is its own recorder: it holds the recording
// clock and grants it the steps.
//
// `on_event` is delivered in every frame, so an event that the script sends to
// itself counts the frames `on_tick` does not see. The controls are the frames
// before the first grant and after the release: there `on_tick` runs in each.

// Frames each held instant lasts, as if its picture took that many samples.
const HELD_FRAMES = [1, 40, 1, 40];
const FREE_FRAMES = 10;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["RecordingClockStatus"], required_inputs: [] }
}

fn on_start(me, ctx) {
    subscribe("HOLD_FRAME");
    this.phase = "armed";
    this.fails = [];
    this.frames = 0;
    this.sim_tick = ();
    this.first_tick = ();
    this.armed_steps = 0;
    this.held_steps = [];
    this.held_polls = [];
    for frames in HELD_FRAMES { this.held_steps.push(0); this.held_polls.push(0); }
    this.armed_polls = 0;
    this.released_polls = 0;
    this.released_steps = 0;
    this.counting = false;
    cmd("HoldRecordingClock", #{ held: true });
}

fn on_tick(me, ctx) {
    if !this.counting {
        this.counting = true;
        emit("HOLD_FRAME");
    }
    let clock = query("RecordingClockStatus");
    if this.phase == "released" {
        if !clock.held { this.released_steps += 1; }
        return;
    }
    if !clock.held { return; }
    let grants = clock.grants.to_int();
    if grants == 0 { this.armed_steps += 1; }
    else { this.held_steps[grants - 1] += 1; }
}

// One poll of the task tree.
fn count_poll() {
    let clock = query("RecordingClockStatus");
    if this.phase == "released" {
        if !clock.held { this.released_polls += 1; }
        return;
    }
    if !clock.held { return; }
    let grants = clock.grants.to_int();
    if grants == 0 { this.armed_polls += 1; }
    else { this.held_polls[grants - 1] += 1; }
}

fn task(me, ctx) {
    seq([wait_until(|m| { this.count_poll(); this.phase == "done" })])
}

fn on_event(me, evt, ctx) {
    if evt.name != "HOLD_FRAME" || this.phase == "done" { return; }
    this.count_frame();
    if this.phase != "done" { emit("HOLD_FRAME"); }
}

fn grant() {
    this.frames = 0;
    this.sim_tick = ();
    cmd("AdvanceRecordingClock", #{ seconds: 0.05 });
}

fn count_frame() {
    let clock = query("RecordingClockStatus");
    if this.phase == "armed" {
        if !clock.held { return; }
        this.frames += 1;
        if this.frames < FREE_FRAMES { return; }
        this.first_tick = clock_snapshot().sim_tick;
        this.instant = 1;
        this.phase = "held";
        this.grant();
        return;
    }
    if this.phase == "held" {
        if clock.grants.to_int() != this.instant { return; }
        // A frame counts once the granted cycles have run.
        let tick = clock_snapshot().sim_tick;
        if this.sim_tick != tick { this.sim_tick = tick; return; }
        this.frames += 1;
        // Rhai folds a constant into a function as a whole value; an index or a
        // method call needs a local.
        let held_frames = HELD_FRAMES;
        if this.frames < held_frames[this.instant - 1] { return; }
        if this.instant < held_frames.len() {
            this.instant += 1;
            this.grant();
            return;
        }
        this.last_tick = tick;
        this.frames = 0;
        this.phase = "released";
        cmd("HoldRecordingClock", #{ held: false });
        return;
    }
    if clock.held { return; }
    this.frames += 1;
    if this.frames < FREE_FRAMES { return; }
    this.phase = "done";
    print(`[hold] on_tick ${this.armed_steps}, ${this.held_steps}, ${this.released_steps}; task ${this.armed_polls}, ${this.held_polls}, ${this.released_polls}`);
    this.fails += [
        t_true(this.last_tick > this.first_tick, "the grants advanced the simulation"),
        t_true(this.held_steps == [1, 1, 1, 1],
            "a held instant runs on_tick once, in 1 frame and in 40: " + this.held_steps),
        t_true(this.held_polls == [1, 1, 1, 1],
            "a held instant polls the task tree once, in 1 frame and in 40: " + this.held_polls),
        t_true(this.armed_steps >= FREE_FRAMES - 1 && this.armed_polls >= FREE_FRAMES - 1,
            `before the first grant the script steps in every frame: ${this.armed_steps}, ${this.armed_polls}`),
        t_true(this.released_steps >= FREE_FRAMES - 1 && this.released_polls >= FREE_FRAMES - 1,
            `after the release the script steps in every frame: ${this.released_steps}, ${this.released_polls}`),
    ];
    report_verdict(this.fails, "RECORDING PRESENTATION HOLD", "RECORDING_PRESENTATION_HOLD");
}
