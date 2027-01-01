---
name: record-video
description: >
  Record deterministic video, PNG sequences or stills from LunCoSim, with a window or fully
  windowless, on this computer or on a rented GPU machine. Use for "record a video", "render a
  cinematic", "render it in 4K", "render on Vast.ai", "capture an episode", "make a film of the
  scene or tutorial", "take a picture at 12 s", several cameras of one event,
  numbers beside the film, a HUD in the film, path-traced takes, and for a take that is
  black, stalled, slow or flickering. For a wrong picture that also shows in the live view
  use render-quality; for general slowness use performance-profiling.
---

# Record a deterministic video

The recorder owns the clock: it advances the simulation `1/fps` per picture and waits for each picture. Machine speed does
not change the result. Reference: [offline recording](../../docs/offline-recording.md).

## 1. A film for LunCo: ask, then use lunco-video

Every video made for LunCo is made in [LunCoSim/lunco-video](https://github.com/LunCoSim/lunco-video), one film Twin per film, not in a
simulation Twin and not in this repository. A take that only checks a change, a bug report or a test needs none of this: go to section 2.

1. **Find it:** `../lunco-video` beside this checkout, beside the Twins, or in `LUNCO_VIDEO`. Not there:
   `git clone https://github.com/LunCoSim/lunco-video.git` beside the Twins. Read its `AGENTS.md`. The repository is
   private: cloning needs a GitHub account of the LunCo team. A rented machine gets the files of one film, never the repository.
2. **Ask the person** in one message what you do not know: what the film shows and for whom, a new film or one of `tools/film.py list`, and
   **where to render: on this computer or on a rented Vast.ai machine.** `tools/film.py plan FILM` gives time and cost for both; add your
   advice. Rented suits 4K, long films and a busy computer. This computer suits drafts and trials, and is the only place for a private Twin.
3. **Follow its `GUIDE.md`:** a person approves the words, then the key frames (`tools/film.py sheet FILM`), then the small draft
   (`make FILM --draft`). `film.py approve` writes that down; a full render and a rental need it. Several computers work on one film with
   `make FILM --shared` or `rent FILM --machines N`; `film.py get FILM` continues a film that was started on another computer.
4. **Agree on a spending limit** before you rent. Then `tools/film.py rent FILM --max-usd LIMIT`; here it is `tools/film.py make FILM`.
   Hyperdrive tracks each rental in *Cloud renders* and stops a machine that makes no progress for 5 minutes. After a failure read its logs
   first, agree on a new limit, then use `--resume`: stored takes are not recorded again.
5. `tools/film.py setup FILM` uses the Twins that are already on this computer and downloads the others from GitHub.
6. An approved film goes to Hyperdrive's storage (`tools/film.py keep FILM`), never into a Twin or a repository. Twins hold no films, takes or sound.

## 2. One command

```sh
# Windowless; exits by itself
"$LUNCOSIM_BIN" --offscreen --scene <scene.usda> --render-quality high \
  --record-offline ~/.cache/take.mp4 --record-fps 30 --record-frames 300

# From a window; stops at --record-frames or when you stop it
"$LUNCOSIM_BIN" --api 4101 --record-offline ~/.cache/take.mp4 --record-fps 30
```

- `.mp4`, `.mkv` or `.mov` needs `ffmpeg`. Any other path is a folder of `frame_%06d.png`.
- Write under `~/.cache/`, never into the repository or the root partition.
- `--offscreen` uses the GPU. `--no-ui` has none and cannot record.
- `--render-quality` is not saved. Pass it on every take of a film.
- Recording starts when the scene is complete, not when the process starts. Do not record lead-in pictures.

## 3. Choose the options

| You want | Option |
|---|---|
| Size of the picture (default 1280x720) | `--record-size 3840x2160` |
| Stills at given simulation times | `--record-at 3.5,12,40` without `--record-frames` |
| One event from several cameras | `--record-cameras /World/CamA,/World/CamB` with `--offscreen` |
| Another camera for the whole take | `--camera Chase`, or its full path |
| Another authored value for this run | `--set /World/Rig/Chase.focalLength=85` |
| Port values beside the film | `--record-signals /World/Rover.speed,/World/Rover.position_y` |
| The same start each time | `--fresh-session` |
| The Twin's panels and labels in the picture | `--record-ui`; the whole window: `--windowed-ui` |
| 4K, or a busy processor | `--record-encoder card` |
| A file that is itself the delivery | `--record-preset medium`; for material to edit keep the fast default |
| Where the time goes | `--record-profile` with `--record-frames 60` |

- **Several cameras.** Pictures with the same number show the same step, so the edit can cut anywhere. Put the camera with the HUD,
  or nearest to a planet, first: panels, globe detail and render origin follow it. Leaf names must differ. The path tracer records one
  camera.
- **4K.** Move one camera between shots. Do not add a camera for each shot: each one keeps its own render targets, and Twins saw about 1 GB
  per camera at 4K.
- **Signals.** One CSV row per picture, with simulation time. Draw captions, gauges and graphs in the edit from this file, never from
  numbers typed by hand. Record the camera's place too if an arrow must sit on a moving part. Say in the film which parts are picture only.
- **`--record-at`** times ascend and count from mission start. A time that is already past when the scene is ready ends the take.
- A mistyped option, unknown prim, port or camera ends the run with a nonzero exit code; an unknown port lists similar names. Pass an option and its value as separate arguments.
- Set `--record-frames` to the last second that the cut needs.
- Takes can run side by side on separate cores (`taskset`) and ports. Check memory first; they share one GPU, so two are far less than
  twice as fast.

**Path tracer:** choose it in Graphics, or set `render.backend = "path_tracer"` and a positive `render.samples_per_pixel` in the Twin. Do
not change renderer settings in a take. A surface it cannot draw stops the take and names the prim: give the shader `surface_at`
([visualize-physics-with-shaders](../visualize-physics-with-shaders/SKILL.md)), use a `UsdPreviewSurface`, or hide the prim. Check
`last_capture_samples` and the raw pictures.

## 4. Cameras and shots

- Let the scene aim the camera: `lunco:cameraPose = "aimed"` follows its target in the same step, and `fStop` with `focusDistance` or
  `lunco:cameraAim:focus` gives depth of field. The log's `lens effects:` line says what is on. See
  [USD domain](../../docs/architecture/21-domain-usd.md).
- **Shots that follow a mission:** `lunco://scripting/lib/shot_list.rhai`. Views and cuts are two lists; a cut chooses its view from the
  mission step's name, time in the step, or a port. A new camera angle then cannot change the mission. Call `problems(views, cuts)` once at
  the start.
- **An unattended episode with takes:** `shot_begin`, `shot_frame`, `shot_end` from `prelude/recording.rhai`, put in order by
  `lib/shots.rhai`. Declare `// @timing presentation`. Time shots with the recorder's `frame_index`. `on_tick` runs once per picture. Contract:
  [offline recording, sections 5 to 9](../../docs/offline-recording.md#8-the-sequencer--libshotsrhai).
- Start an unattended episode with an observer-only `on_start` that holds the simulation before its first tick. If nobody may take control,
  use a scene whose `control.authority.claim` policy returns false; releasing control once is not enough.
- Do not drive steps from a second remote loop.

## 5. Wait for a HUD

With `--record-ui` or `--windowed-ui`, the hook `runtime.ui.recording` can name panels that must be drawn before a picture counts. It gets
`all_surface_ids`, `visible_surface_ids` and `recording_active`, and returns ids from `visible_surface_ids`. The default returns `[]`. An
unknown, hidden or repeated id rejects the whole answer, and the take then waits for no panel. It neither shows nor hides a panel.

In the Twin's `policy/index.toml` (one manifest per Twin; see [author-hook-policy](../author-hook-policy/SKILL.md)):

```toml
[[policies]]
hook = "runtime.ui.recording"
source = "recording.rhai"
entry = "surfaces_of_the_take"
skip_when_hook_unavailable = true
```

```rhai
fn surfaces_of_the_take(facts) {
    if "flight-hud" in facts.visible_surface_ids { ["flight-hud"] } else { [] }
}
```

## 6. Watch and diagnose

`GetOfflineRecordingStatus` works over the API at any time. In a scenario use `request_query` and read `query_answer(id).data` on a later
update; `RecordingClockStatus` answers at once. `CaptureScreenshot` is refused during a take.

| Problem | Do |
|---|---|
| Never starts | Read `startup_blocker` and `visual_pending_reasons`, or the log line `no picture yet`. `the host's scene has not arrived`: the client is not let in; read `last_error` of `NetworkStatus` |
| Stops moving | `frame_index`, `is_waiting_for_frame`, readiness, encoder log. A Modelica step or a hold delays a picture; that is normal |
| Black | Check the camera and its exposure, then the raw pictures. Terrain lies at its DEM height: a camera aimed at height 0 can miss all of it |
| Ends with an error | `failure`. Usual causes: full disk, lost graphics device, a missing camera or port. Pictures up to then are complete |
| Loading bar in the first pictures | A defect: do not crop it. Check the raw first frames |
| Slow | The log every five seconds and at the end says where time went. About 1.1 to 1.3 application frames per picture is right with `--record-profile`. Measure with the GPU otherwise idle. The recorder is rarely the cause; a material or model is |
| Depends on earlier use | `--fresh-session` |

Stop with `StopOfflineRecording`, also while it still waits. `.tmp` files after a killed run are harmless.
A film that was cut off [still plays](../../docs/offline-recording.md#a-take-that-is-cut-off).

## 7. Check the take

```sh
scripts/check_film.py take.mp4 --sheets ~/.cache/flicker     # exit 1 when it finds something
```

It lists places that change and change back, strongest first. `--within 3` also finds blinks of up to three pictures. Run it before titles are
drawn on the film. Flames, wheels and glitter also change back, so look at the sheets. Then watch the film: picture count and exit code do not
prove what it shows.

## Rules

- Never freeze the clock for readback, and never write `TimeUpdateStrategy` or `WinitSettings` elsewhere. Only `AdvanceRecordingClock` moves
  time in a take.
- Uncapped window presentation does not make recording faster.
- Capture code lives in `lunco-capture`; the window and `--offscreen` share it.
