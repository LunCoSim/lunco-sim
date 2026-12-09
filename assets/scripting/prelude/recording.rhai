// ── Offline shot recording ──
//
// The plumbing every shot-sequencing scenario repeats: open a shot, read how far
// the recorder has got, close it, and hand the world back at the end. A scenario
// keeps its own state (which shot, which camera) and calls these; nothing here
// holds state, so the flat prelude namespace stays safe.
//
// Shot duration comes from the simulation's recording clock: the recorder
// grants it one frame per landed image. Presentation programs continue
// sequencing while shared simulation admission is held; every explicit step
// advances physics, Modelica and simulation timers together.

/// Open a shot from a `// @timing presentation` scenario.
fn shot_begin(dir, fps, frozen) {
    if execution_context().clock != "presentation" {
        throw("shot sequencing requires // @timing presentation");
    }
    cmd("StartOfflineRecording", #{ output_dir: dir, fps: fps });
    cmd("StepSimulation", #{ hold: frozen });
}

/// Images landed so far in the current shot, or `-1` if nothing is recording.
///
/// Reads the simulation-owned `RecordingClockStatus`: a recorder holds the
/// clock from arming to stop and grants it one frame per landed image. A frame
/// callback that runs on a new count runs in the simulation update that applied
/// the grant, so a step it requests lands before the recorder can capture the
/// next image — in one World or with the window on its own.
fn shot_frame() {
    let clock = query("RecordingClockStatus");
    if type_of(clock) == "()" || clock.held != true { return -1; }
    return clock.grants.to_int();
}

/// Advance a held simulation by exactly one shared fixed cycle.
///
/// Call once per captured frame on an animated beat: motion is then locked to
/// captured frames, so the result is identical regardless of machine speed. The
/// step is spent inside the fixed loop, where physics actually integrates.
fn shot_step() {
    let result = cmd("StepSimulation", #{ steps: 1 });
    if result.ok != true { throw(result.to_string()); }
    result
}

/// Close the current shot.
fn shot_end() {
    cmd("StopOfflineRecording", #{});
}

/// Finish the episode: release the simulation hold so the scene is left simulating
/// normally, then exit the app so an unattended run terminates on its own.
fn recording_finish() {
    cmd("StepSimulation", #{ hold: false });
    cmd("CloseWindow", #{});
}

/// Standard shot destination: `<out>/shot_NN/take.mp4`, 1-based and zero-padded
/// to match what the assembly step globs. A video destination makes the recorder
/// stream frames straight into ffmpeg (no per-frame PNGs); on a machine without
/// ffmpeg it demotes itself to a PNG sequence in `shot_NN/take.frames`, which
/// the assembly step handles as the fallback.
fn shot_dir(out, idx) {
    let n = idx + 1;
    let pad = if n < 10 { "0" } else { "" };
    return out + "/shot_" + pad + n + "/take.mp4";
}
