---
name: record-video
description: >
  How to record deterministic video or PNG sequences from the luncosim —
  windowed or fully windowless. Trigger whenever the user asks to "record a
  video", "capture an episode", "render a cinematic", "make a recording of the
  scene/tutorial", to record without opening a window / on a headless box, or
  when a scenario needs frame-exact capture. Covers the one-command CLI takes
  (`--record-offline`, `--offscreen`), the video-vs-PNG destination rule, the
  rhai shot sequencer, and how to check progress and diagnose a black or
  stalled take.
---

# Record a deterministic video

The recorder supplies `1/fps` per frame through the shared transport. A held
simulation advances only through explicit `StepSimulation` requests. Output
sequencing uses frame index, independent of machine speed. Causal preparation
holds retain each image's admitted time; readback waits until the hold clears
and the shared runner completes its queued cycles. An effective clock pause
from that hold does not mean that the image is complete. Full design:
[`docs/offline-recording.md`](../../docs/offline-recording.md).

## The one-command take (start here)

For the experimental reference path tracer, select it in Graphics or use the
Twin's `render.backend = "path_tracer"` override with a positive
`render.samples_per_pixel`. The recorder holds each completed simulation state
for its render samples. Verify `last_capture_samples`, frame/tick receipts and
raw pictures; fps and a sample counter alone do not prove visual acceptance.
An unsupported scene must report `failure`, end with `active:false` and
`pending:false`, and produce no images. A CLI take exits with an error even if
no image was saved. `renderer_pending_reason` instead identifies temporary
material preparation. An opaque WESL surface is traced if its shader declares
`lunco.surface.v1`. A refusal names the prim and the way out: give the shader
the function `surface_at` of `lunco://shaders/surface.wesl`, hide the prim for
the take (`visibility = "invisible"`), or give it a standard
(`UsdPreviewSurface`) material. Keep
renderer settings fixed throughout a take. The current compatibility boundary
is documented in [Offline Recording](../../docs/offline-recording.md).

```sh
# Windowless: no window or workbench, renders offscreen, EXITS BY ITSELF when done
"$LUNCOSIM_BIN" --api 4101 \
  --offscreen --render-quality high \
  --record-offline ~/.cache/take.mp4 --record-fps 30 --record-frames 300

# Windowed variant (records the live window; you stop it, or pass --record-frames)
"$LUNCOSIM_BIN" --api 4101 --record-offline ~/.cache/take.mp4 --record-fps 30
```

- Recording starts **after the scene-visuals readiness gate**, not at process
  start — don't be surprised by a few seconds of warm-up before frame 0. For a
  USD scene this gate includes the stage's awaiting prims, queued visual
  projections, asynchronously generated meshes, and the selected image camera;
  a Rhai verdict or one early `Mesh3d` is not sufficient evidence that the render
  view has participants.
- Windowed UI capture additionally waits for a clean rendered presentation
  without loading progress. The recorder holds the current logical image if
  loading returns, so neither opening frames nor later frames may burn in a
  loading indicator. Check the raw opening frames before accepting a take;
  cropping an indicator is not proof that capture waited correctly.
- **Destination picks the format**: `.mp4`/`.mkv`/`.mov` streams into `ffmpeg`
  (one small file); any other path is a directory of `frame_%06d.png`. A video
  destination requires `ffmpeg`; otherwise the request is rejected. Choose a PNG
  directory explicitly for frame sequences.
- `--record-size WxH` sets the offscreen resolution (default 1280x720, the
  windowed default); a bad value ends the run with exit code 1. `--scene PATH`
  picks the scene, as usual.
- **Record fast by default.** Leave `--record-preset` out: the default
  (`ultrafast`) streams frames into `ffmpeg` with the cheapest H.264 settings.
  A take is working material, and the edit encodes it again, so a slower preset
  buys nothing there. On one 1920x1080 film `--record-preset medium` on six
  cores held a take to about 10 frames a second; pass `veryfast` or `medium`
  only for a file that is itself the delivered video.
- **A 4K take, or a busy processor: `--record-encoder card`.** The graphics card
  compresses the film and the processor stays with the simulation. The default
  x264 works on every computer. If no card encoder works, x264
  takes over and the log says why.
- **Record only what the edit uses.** A take renders every frame from the
  scene's start, so set `--record-frames` to the last second the cut needs, not
  to the scene's length.
- **Pictures at given moments: `--record-at T1,T2,...`** (with
  `--record-offline`, without `--record-frames`). The run takes one picture at
  each listed simulation time, in seconds since the scene's mission start and
  ascending, then stops. Nothing is drawn in between, and picture `n` shows the
  last completed step at or before time `n`. A time that cannot be met is a
  failure: the take ends with an error if the first time has already passed
  when the scene is ready. The camera, or the list of `--record-cameras`,
  applies to every picture of the run.
- **One event from several cameras: `--record-cameras /World/CamA,/World/CamB`**
  (with `--offscreen` and `--record-offline`, without `--camera`). One run
  writes `take-CamA.mp4` and `take-CamB.mp4`, or `take/CamA/` and `take/CamB/`
  for pictures. Pictures with the same number show the same simulation step, so
  the edit can cut between the files at any picture. Use it in place of one run
  for each camera. It works with `--record-frames`, `--record-at` and
  `--record-signals` (one CSV for the take). Give full prim paths. A path
  without a camera ends the run before the first picture, and two cameras with
  one leaf name are refused. Put the camera that shows the HUD, or that is
  nearest to a planet's surface, first: only the first camera's picture has the
  HUD, and the globe's detail follows it. The path tracer records one camera a
  run. Details:
  [Several cameras in one take](../../docs/offline-recording.md#several-cameras-in-one-take).
- **Another camera for the whole take: `--camera NAME`.** A camera's leaf name
  or its full prim path (`--camera Chase`, `--camera /World/Rig/Chase`). It is
  the operator's choice, as a pick in the Camera menu is, so the scene's script
  (`SetActiveCamera`) and its camera track do not take the view back. A name the
  scene does not have ends the run with exit code 1 and lists its cameras. Do
  not copy a Twin or patch its script to get another view.
- **Another value for one take: `--set PRIM.ATTRIBUTE=VALUE`** (several
  allowed), for an attribute the startup scene authors:
  `--set /World/Rig/Chase.focalLength=85`. It holds for this run only and
  nothing is written to the Twin. An unknown prim or attribute, or a value of
  another type, ends the run with exit code 1 and names it.
- **Numbers with the film: `--record-signals PRIM.PORT,...`** writes
  `take.csv` beside `take.mp4` (`signals.csv` in a directory of pictures), one
  row per picture: its number, simulation time, wall time and each port's value
  at that picture, for example
  `--record-signals /World/Rover.speed,/World/Rover.position_y`. Any port of
  the Ports panel works: model and script outputs, joints, body states. A wrong
  prim or port ends the run with an error before the first picture, and the
  message lists similar names. What the composed stage rules out ends the run
  before the scene is loaded. In a scene with a script, which can add prims, the
  log warns then and the run ends when the scene is ready. Use it for
  graphs and captions in the edit in place of reading values from the picture.
- **The same start every time: `--fresh-session`.** The run ignores the Twin's
  saved session (open documents, layout, views, runtime edits) and does not
  change it. Use it when a take or a still must not depend on how the Twin was
  last used.
- **A mistyped option ends the run.** An argument that is no launch option and no
  value of one ends the launch with exit code 1 and names the closest option
  (`--record-fpz` → `--record-fps`). Pass an option and its value as separate
  arguments; a shell variable that holds both must be split. `luncosim --help`
  lists every option.
- **Let the camera do the camera work.** A camera with
  `lunco:cameraPose = "aimed"` follows and frames its target in the same step
  as the target's pose, and a camera with `fStop` (and `focusDistance`, or
  `lunco:cameraAim:focus`) has depth of field in both renderers. The take's
  start line in the log says which lens effects are on (`lens effects: ...`),
  so check it before a long take. Author these in the scene in place of pose
  maths in a script; see
  [USD domain](../../docs/architecture/21-domain-usd.md). For a move the aim
  attributes cannot say, the
  [script function reference](../../docs/scripting-guide.md#vector-rotation-and-celestial-functions)
  lists the vector, rotation and celestial functions.
- **Several takes at once.** Independent takes can run side by side, each on its
  own cores (`taskset -c 0-5`, `6-11`, ...) and, with `--api`, its own port.
  Count memory first: one 1920x1080 take of a planet-scale scene held about
  4 GB, and three of them made a 15 GB laptop swap until recording all but
  stopped. The lanes share one GPU, so two give well under twice the speed.
- **Read the progress lines.** A take logs every five seconds how many pictures
  are written and what the last one cost, and ends with the seconds a picture
  went to: the app's own frames, drawing, the simulation's step, the scene's
  looks, the encoder. The shares add up; the largest is the one to make cheaper. The scene is drawn once per picture, so
  a slow take is a costly material or a costly model, not the recorder; a
  picture that takes over two seconds gets a line naming what it waits for.
- **Slow take? Add `--record-profile`** to a short one (`--record-frames 60`).
  It logs app frames a picture (about 1.1 to 1.3 is right; more means frames
  that wait, and the line "by what the recorder did" names for what), the
  render by stage and by pass (the path tracer's pass is `pathtracer`), the
  cameras drawn, and each model's step time.
  Measure with the card idle (`nvidia-smi`): another process on it distorts
  every number.
  Do not pace a take from outside or record lead-in pictures. The take keeps the computer awake by itself
  (`--record-allow-sleep` turns that off) and exits with an error if it wrote
  fewer pictures than asked, or if the graphics device was lost.
- **Output goes under `~/.cache/...`**, never `/tmp` (root partition) and never
  the repo.

## Offscreen mode: what to know

- `--offscreen` is GPU-full windowless — NOT `--no-ui` (which drops the GPU and
  cannot capture anything).
- `--render-quality high` selects the highest shipped renderer budget for the
  process: shadows, sky cubemap, lunar terrain LOD, and tessellation. It
  is not saved as the user's Graphics setting, so pass it on every take of a
  film. USD still owns the authored terrain/sky shader sources; this flag does not swap them.
- There is no workbench window; the shared authored camera policy and viewport
  selection still own the selected pose. A scene without a valid presentation
  camera fails the camera contract rather than capturing black frames.
- The selected authored camera draws the capture image itself, as it would draw a
  window: same transform, projection, exposure, tonemapping, MSAA and DomeLight
  background, HDR and bloom. Only the finished picture is converted to 8 bits.
- `--offscreen --api PORT` (without `--record-offline`) gives a windowless
  interactive instance: `StartOfflineRecording` / `CaptureScreenshot` work over
  HTTP and read the offscreen target.
- A take, and each still of `--offscreen`, shows the scene alone. Add `--record-ui`
  to show the labels authored with `lunco:billboard` and the panels of the Twin's
  runtime UI manifest that belong to the scene view. The application's own
  surfaces are never in the picture. A window recorded with `--windowed-ui` keeps
  its whole interface.
- Terrain appearance fixtures keep the DEM's authored elevation datum. Author
  the presentation camera near that datum; a camera aimed at elevation zero can
  validly cull every terrain tile. The terrain graphics gate also checks the
  full PNG and far/middle/near bands for real relief, not just file creation.

## Which HUD a take must show: `runtime.ui.recording`

The recorder can wait until chosen HTML surfaces are in the picture. This needs
`--record-ui` or `--windowed-ui`: a take of the scene alone does not ask the
policy. While a take is active, the `runtime.ui.recording` policy receives

- `all_surface_ids`: every surface id of the runtime UI manifest;
- `visible_surface_ids`: the ones the scene shows now;
- `recording_active`: `true`;

and returns the ids the take needs. While one of those surfaces is not yet
mounted, laid out and drawn, the recorder holds the picture and names it in
`visual_pending_reasons` of `GetOfflineRecordingStatus`. The policy does not
show or hide anything: a surface that is visible is drawn whether it is listed
or not. An id that is unknown, hidden or given twice, or that is not a string,
refuses the whole answer: the status bus reports `runtime UI recording policy
rejected: ...`, and the take goes on without waiting for any surface. So return
only ids from `visible_surface_ids`. The policy applies to takes only, not to
`CaptureScreenshot`. The default
(`assets/scripting/policy/runtime_ui_recording.rhai`) returns `[]`: wait for no
surface.

Example: a Twin whose film needs its `flight-hud` surface. In the Twin,
`policy/index.toml`:

```toml
kind = "lunco.policy.v1"
scope = "twin"

[startup]
source = "recording.rhai"
entry = "install"

[[policies]]
hook = "runtime.ui.recording"
source = "recording.rhai"
entry = "surfaces_of_the_take"
skip_when_hook_unavailable = true
```

and `policy/recording.rhai`:

```rhai
fn install(policies) {
    let order = [];
    for policy in policies {
        order.push(install_manifest_policy(policy.hook, policy.entry, policy.source,
            policy.policy_file, policy.deterministic, policy.required));
    }
    order
}

// The HUD belongs to the flight scenes: ask for it only where it is visible.
fn surfaces_of_the_take(facts) {
    if "flight-hud" in facts.visible_surface_ids { ["flight-hud"] } else { [] }
}
```

A Twin has one policy manifest, so add the entry to it if it exists. See
[author-hook-policy](../author-hook-policy/SKILL.md).

## Scripted episodes (rhai)

An unattended episode should replace an interactive scene's possession startup
with an observer-only `on_start` that holds simulation before its first tick.
If operator takeover must be excluded, use an isolated asset composition with
`control.authority.claim` returning false. Merely releasing control once does
not stop a later scene click from acquiring the vehicle. The shared default
policy permits normal interaction. Keep shot order and control inputs in the
native Rhai task tree; remote scene load and launch do not require a second
simulation/control loop.

Multi-shot episodes run on the shot sequencer — `shot_begin`/`shot_frame`/
`shot_end` from `prelude/recording.rhai`, sequenced by `lib/shots.rhai`. Shot
timing uses the recorder's `frame_index`. Declare `// @timing presentation`
so sequencing continues while `StepSimulation` holds the shared physics, Modelica
and simulation-timer clock. Explicit steps use the normal fixed-cycle runner
and respect all admission barriers. After the first grant, `on_tick` and the
task tree run once for each picture's instant, not once per sample; events
arrive in every frame. The sequencer
contract: [`docs/offline-recording.md`](../../docs/offline-recording.md) §5–§9.

## Check progress / diagnose

Use `GetOfflineRecordingStatus` and measurement queries during a take. From a
scenario (simulation World) request it and read the answer on a later update;
sequence frames with the synchronous `RecordingClockStatus` (`shot_frame()`).
`CaptureScreenshot` rejects while recording is pending or active because the
recorder owns the capture target. For visual QA, capture before recording or
extract a frame from the finished video.

```rhai
let id = request_query("GetOfflineRecordingStatus", #{});
query_answer(id).data   // once its status is "ok"
// #{ active, pending, frame_index, is_waiting_for_frame, last_capture_sim_tick,
//    ui_presentation_required, ui_presentation_ready }
query("RecordingClockStatus")   // #{ held, grants, advanced_secs }
```

- **Stalled?** Check `active`, `frame_index`, `is_waiting_for_frame`,
  `startup_blocker`, `visual_pending_reasons`, and the readiness/encoder log.
  A pending readback holds the frame; a pending shared
  cycle or Modelica receipt holds capture until that cycle completes.
- **Black video?** Inspect the authored camera contract, exact image-target
  receipt, and captured-frame pixels. The readiness gate requires an admitted
  camera and all occupied color-phase pipelines. A terminal owner diagnostic
  is recorded as `failure`, not converted into another camera.
- **Take aborted?** A failed frame save aborts loudly and names the frame; the
  sequence up to it is intact. Disk-full is the usual cause.
- **Stopped or killed take?** The film plays up to its last encoded pictures: every
  picture enters the file with its own index entry, and `ffmpeg` runs in its own
  process group, so Ctrl-C or a kill of the simulator lets it write what it was
  handed. If `ffmpeg` itself is killed, the pictures inside the encoder are lost
  (13 with `ultrafast` and 56 with `medium` on 32 threads). An `.mp4` or `.mov`
  that was cut off is fragmented; for an editor that does not open it, run
  `ffmpeg -i take.mp4 -c copy fixed.mp4`. A take that ends normally gets one
  index by itself; this needs free space for a second copy of the film for a
  moment.
- A killed run may leave `.tmp` files next to frames — litter, not corruption;
  writes are atomic.
- Stop through `StopOfflineRecording`, including an armed request still waiting
  for visuals. It releases the simulation's recording clock, which restores
  the prior update source and execution mode; returning to realtime admits no
  capture wall-time gap.
- A native window records in its own World while the simulation runs on its
  thread: the recorder holds and grants the simulation's recording clock and
  captures each settled tick once the window presents it (doc §2), so a
  windowed take and an `--offscreen` take advance identical frame times.

## Check a finished take for flicker

```sh
scripts/check_film.py take.mp4 --sheets /tmp/flicker        # exit 1 when it finds something
```

It lists places that change and change back in the next picture, strongest first,
with the time, the place and the strength in grey levels of 255; `--sheets` writes
a strip of pictures for each. `--within 3` also finds blinks of up to three
pictures. Camera cuts and plain motion are left out. Three minutes of 4K video
take about four minutes.

- Run it on the take **before titles and readouts are drawn on it**: still
  letters over moving ground score up to about 10.
- Flames, spinning wheels and glitter also change back. Look at the sheets of
  the strongest events; the number of events alone says little.

## Rules

- NEVER "fix" slowness by freezing the clock for readback or writing
  `TimeUpdateStrategy`/`WinitSettings` anywhere new — each knob has exactly one
  writer (doc §2); the recorder advances time only through
  `AdvanceRecordingClock`.
- Uncapped presentation (the windowed default) does NOT speed up recording
  (measured slower: presenting flat-out starves the save workers).
- Frame pacing, capture, and saving live in `lunco-capture`; the workbench and
  offscreen host install the same capability, while the CLI only arms the
  recorder state the commands use.
