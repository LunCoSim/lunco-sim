# Offline Recording

> Status: Active · Audience: anyone who records a film, and contributors on `lunco-capture`

A take is a sequence of pictures, each of one settled simulation step. The computer's speed changes how long the take needs, never what it shows. To make one step by step, use the
[`record-video`](../skills/record-video/SKILL.md) skill; this document is the reference.

| Part | Where |
|---|---|
| Recorder: capture, readback, pacing, PNG and video output | `crates/lunco-capture` |
| Script verbs | [`prelude/recording.rhai`](../assets/scripting/prelude/recording.rhai) |
| Shot sequencer | [`lib/shots.rhai`](../assets/scripting/lib/shots.rhai) |
| Camera moves | [architecture 51](architecture/51-cinematic-camera.md) |

---

## 1. One command in, one video out

```sh
# A window: record the scene once its visuals are ready
luncosim --record-offline take.mp4 --record-fps 30

# No window: renders offscreen and exits when the take is written
luncosim --offscreen --scene scene.usda --render-quality high \
  --record-offline take.mp4 --record-fps 30 --record-frames 300
```

| Flag | Meaning |
|---|---|
| `--record-offline <dir\|out.mp4>` | arm a take. `.mp4`, `.mkv` and `.mov` make a video, anything else a folder of `frame_%06d.png` |
| `--record-fps N` | pictures per second of simulation, 60 by default |
| `--record-frames N` | stop after N pictures |
| `--record-at T1,T2,...` | one picture at each of these simulation times (seconds since mission start, ascending), then stop. Nothing is drawn between them. Fails when the first time has passed, or when a model compresses time inside itself |
| `--record-cameras PRIM,...` | [several cameras in one take](#several-cameras-in-one-take). Needs `--offscreen`; not with `--camera` |
| `--record-signals PRIM.PORT,...` | [signals beside the film](#signals-beside-the-film) |
| `--record-ui`, `--windowed-ui` | [the interface in a take](#the-interface-in-a-take) |
| `--record-profile` | log what each picture cost |
| `--record-encoder <x264\|card>` | compress on the processor (default) or the graphics card. Without a working card encoder x264 is used, with a warning |
| `--record-bitrate <kbit/s>` | a constant data rate with a key frame every two seconds and no reordered pictures: a take into a pipe can then be broadcast without compressing it again. After its first picture it does not wait for finer terrain: the film goes on and the ground refines in view. Default: constant quality |
| `--record-preset <ultrafast\|veryfast\|medium>` | H.264 preset of a video, `ultrafast` by default |
| `--record-allow-sleep` | let the computer sleep. By default a take prevents it, because sleep loses the graphics device and the take |
| `--offscreen` | GPU rendering without a window |
| `--record-size WxH` | offscreen size, 1280x720 by default |
| `--record-scale F` | size of the interface in an offscreen take, 1 by default |
| `--camera NAME` | the camera by prim path or leaf name. It is the operator's choice, so the scene's script and camera track do not take it back; only `SetUserCamera` does |
| `--set PRIM.ATTRIBUTE=VALUE` | another start value for this run, as USD text: `--set /World/Rig/Chase.focalLength=85`. Repeatable. The Twin is not changed |
| `--fresh-session` | ignore the Twin's saved session and leave it unchanged |
| `--render-quality <low\|balanced\|high>` | quality for this run. `high` raises shadow, sky, terrain and tessellation budgets |
| `--vertical` | a 540x960 window; offscreen uses `--record-size` |

An unknown option, a wrong value, a missing camera or an unknown attribute ends the launch with exit code 1 and a message. Nothing is replaced by a default. `--no-ui` has no GPU and cannot record.
`luncosim --help` lists every option.

**Video needs `ffmpeg`.** It is checked before the take; without it the request is refused. Record a folder of pictures instead.

**When it starts.** The take waits until the scene, its cameras, shaders, meshes and terrain are ready, and, for a take that shows the interface, until no loading progress is drawn. It checks again before each
picture. `GetOfflineRecordingStatus` reports `pending`, `startup_blocker` and `failure`. A scene without a valid presentation camera fails the take.
While it waits, the log says for what: after five seconds, then at most once a minute.

**On a network client** the take also waits for the scene of the host. Until that is there the recording clock runs on the computer's time, so the client can connect; from then on only the recorder
moves it. The connection itself stays alive on the computer's time during the whole take.

**How it ends.** A failed encoder, a full disk or a lost graphics device ends the take with exit code 1; what is written is finalized. After a lost device, start the program again. A take with fewer pictures than
requested exits with an error.

`CaptureScreenshot` is refused while a take is pending or active. Take a still before it, or extract a frame.

### Path tracing

Raster rendering is the default. Choose the path tracer in Settings → Graphics or in the Twin:

```toml
[settings]
"render.backend" = "path_tracer"
"render.samples_per_pixel" = 128
```

More samples cost real time, never simulation steps. A take locks these settings.

| In the scene | Path tracer |
|---|---|
| `UsdPreviewSurface` values and textures | traced. Roughness and metallic come from one picture, in green and blue |
| `doubleSided` | honoured. A camera ray passes through the back of a one-sided surface |
| A `Sphere`, `Cylinder` or `Cube` with a volume material | traced: `uniform_medium.wesl`, or a shader that declares `lunco.medium.v1` ([media](architecture/50-usd-driven-visuals.md#media-given-as-functions)), such as `plume.wesl`, `mist.wesl` and `smoke.wesl`. At most 32 visible media. `VolumeLightAPI` gives less noise near a bright medium |
| An opaque WESL surface that declares `lunco.surface.v1` | traced ([surfaces](architecture/50-usd-driven-visuals.md#surfaces-given-as-functions)). A small bright one gives grain: light the scene with a lamp. No texture reads, `dpdx`, `dpdy` or `fwidth` |
| Any other opaque WESL surface | **refused** with its prim path. Add `surface_at` to the shader, hide the prim or use a standard material |
| A see-through WESL surface | drawn over the picture. Rays do not see it: no reflection, shadow or light |
| Alpha-tested materials, order-independent transparency | **refused** |
| `DistantLight`, `DomeLight`, the sky of a body with air | traced, with haze between surfaces |
| `SphereLight`, `RectLight` | traced with the rasterizer's power and range. Every light casts a shadow; `inputs:shadow:enable = false` is not honoured. A `RectLight` texture is not drawn. `lunco:light:standsFor` leaves the lamp out while the volume that it names is traced |
| `fStop`, `focusDistance` | traced |
| A fine texture far away | no mip levels: raise the samples |

A take ends with the prim path and reason when a surface does not reach the ray-traced scene, is flattened by a zero scale, gives an invalid value, or passes a limit of the medium (extinction × length over 256 for
functions or 128 for `uniform_medium`, more than 512 steps), because the picture would lack light. It also ends when the camera moves during a held step. One camera per take.

---

## 2. The knobs — one writer each

| Knob | Only writer |
|---|---|
| Simulation time | the recording clock in `lunco-time`: `HoldRecordingClock`, then `AdvanceRecordingClock` once per picture |
| `SimulationExecutionMode` | the recording clock, on hold and release |
| `WinitSettings` | `sim_focus_pace` in `lunco-modelica-ui` |
| `Window::present_mode` | the recorder |

Two writers of one knob fail silently: the last one each frame wins. To keep an application awake, hold a `lunco_core_runtime::FramePacingDemand`; do not write `WinitSettings`. The recorder never writes
`TimeUpdateStrategy`.

---

## 3. The capture cycle

1. **Step.** The recorder grants the held clock `1/fps`. The simulation runs all its fixed cycles and waits for its models.
2. **Settle.** Terrain tiles for the camera's new place are chosen and built. A view that waits 300 s for the same work ends the take and names it.
3. **Draw once**, when the clock has settled and the window presents that step. The next step is granted in the same frame.
4. **Read and write.** Up to three pictures are in flight and three may wait for the encoder; then the clock waits. No picture is dropped.

A path-traced picture, a window screenshot and a take without its own count keep one picture in flight.

**Several fixed ticks can run per picture**, and their number varies. Never count ticks to time a shot; see [§5](#5-two-invariants-that-fail-silently).

### The same pictures each time

A picture depends on the scene and the step. Shader time is the simulation time. Coplanar faces can still differ in single pixels, and contacts can drift (§10). Do not slow a take from outside, and do not record
lead-in pictures to cut off. Gate: `recording_repeats`.

### The interface in a take

A take shows the scene alone. Labels and panels are for the operator.

- `--record-ui` adds the Twin's own panels that are visible in the scene view, and the labels of prims (`lunco:billboard`). The application's own HTML surfaces are never in the picture. A take from a window also
  shows workbench panels that float over the scene.
- `--presentation` shows only the surfaces made for it: those with `"visible_in_perspective": "presentation"`, from the application or the Twin. No menu, notice, label or panel is drawn, not even of the system layer, so a server cannot put anything over the picture. Its templates, stylesheets and manifest are read again when their files change, while the film goes on.
- `--windowed-ui` records the whole window.
- `CaptureScreenshot` follows the same rule offscreen; from a window it shows the window.
- `ToggleInputOverlay` shows the key presses where the script wants them.

The rule is `RuntimeUiAudience` in `lunco_ui`. Gates: `offscreen_ui_drawn`, `recording_scene_alone`.

### Several cameras in one take

```sh
luncosim --offscreen --scene scene.usda --record-offline out.mp4 \
  --record-frames 300 --record-cameras /World/CamA,/World/CamB
```

`out.mp4` becomes `out-CamA.mp4` and `out-CamB.mp4`; a folder gets one subfolder per camera. Pictures with one number show the same step, and all outputs have the same count. The scene is simulated once.

- **Put the most demanding camera first.** With `--record-ui`, only it gets panels and labels. The detail of a planet's globe, its shadow edge, the orbit marks and the render origin follow it too, so a camera very far away
  has less position precision.
- Give full prim paths with different leaf names. A path without a camera, a camera that leaves the scene, and more than one camera with the path tracer are errors.

### Signals beside the film

`--record-signals /World/Rover.speed,/World/Engine.thrust` writes `take.csv` beside `take.mp4`, or `signals.csv` in the folder: one row per picture with `picture`, `sim_s`, `wall_s` and the values of the tick that the
picture shows.

```text
picture,sim_s,wall_s,/World/Rover.speed,/World/Engine.thrust
0,0,0.004,0,1200
```

A signal is a prim path, a dot and a port name as in the Ports panel. An unknown one ends the take before the first picture, with an error that lists similar names. What the composed stage rules out ends the run before the scene loads; if a script of the scene can still add prims, that early check only warns. A port without a value yet leaves its field empty; one that never has a value is an error.

### A take that is cut off

A film that is stopped or killed plays up to the last picture its encoder wrote. `ffmpeg` runs in its own process group, so it finishes what it was handed when the simulator is stopped. A `.mp4` or `.mov` that was cut off is fragmented; if an editor does not open it, run `ffmpeg -i take.mp4 -c copy fixed.mp4`. A take that ends normally is copied once, without encoding again, to get one ordinary index; this needs room for a second copy for a moment.

### Where a take spends its time

Every five seconds the log shows progress, and a picture slower than two seconds names what it waits for. At the end it gives the totals: the largest share says what to make cheaper. `--record-profile` adds the render stages, passes,
cameras, models and encoder. Measure with the graphics card idle.

---

## 4. Commands and queries

| Command | Effect |
|---|---|
| `StartOfflineRecording { output_dir, fps }` | hold the clock and begin |
| `StopOfflineRecording` | end or cancel, and restore the clock |
| `StepSimulation { hold }`, `StepSimulation { steps }` | freeze or release automatic stepping; run exact fixed cycles while held |
| `ToggleInputOverlay { enabled }` | show the key-press readout |
| `CloseWindow` | end an unattended run |

```rhai
query("RecordingClockStatus")                          // #{ held, grants, advanced_secs }
let id = request_query("GetOfflineRecordingStatus", #{});
query_answer(id)                                       // on a later update: #{ ok, status, data }
```

The recorder lives in the window's World and scripts in the simulation, so a script requests the recording status and reads the answer later. A blocking `query` of it is refused.

> [!WARNING]
> `query` returns the data directly, without an envelope, or `()`. Test a known key. `st.status == "Ok"` on it is never what you want, because a missing key reads as `()`.

---

## 5. Two invariants that fail silently

1. **Time a shot by completed pictures** (`shot_frame()`), never by ticks or by counting script steps.
2. **Sequence shots in a `// @timing presentation` script.** `StepSimulation` freezes simulation timers too, so a simulation script would wait forever.

While the recorder holds an instant, `on_tick` and the task tree of a presentation script run once for that instant, whether the picture needs one frame or 128 samples. They run again if `shot_step()` moves the tick. `on_event` is delivered in
every frame. Before the first grant and after the stop, scripts step in every frame. Gate: `recording_presentation_hold`.

---

## 6. The prelude verbs

| Verb | Meaning |
|---|---|
| `shot_begin(dir, fps, frozen)` | start a take, and hold the simulation when `frozen` |
| `shot_frame()` | pictures so far, or `-1` when nothing records |
| `shot_step()` | run one fixed cycle of a held simulation |
| `shot_end()` | stop the take |
| `recording_finish()` | release the hold and close the window |
| `shot_dir(out, idx)` | `<out>/shot_NN/raw_frames`, counted from `shot_01` |

---

## 7. `frozen` controls determinism, not motion

`frozen: true` means that physics advances **only by an explicit `shot_step()`**.

| Beat | Result |
|---|---|
| `frozen: true`, no `frame` callback | a still picture |
| `frozen: true`, a `frame` callback with `shot_step()` | one step per picture, the same on every computer |
| `frozen: false` | physics runs on the recording clock; the number of steps per picture is not fixed by the shot |

Command first, then step, or the step uses the setpoint of the picture before:

```rhai
let fly = |m, f| {
    cmd("SetPorts", #{ target: m, writes: [["guidance_throttle", 0.6]], seq: 0, tick: 0 });
    shot_step();
};
```

---

## 8. The sequencer — `lib/shots.rhai`

```rhai
// @timing presentation
fn task(me, ctx) {
    import "/scripting/lib/shots" as shots;
    let out = "<episode>/shots";
    shots::episode([
        shots::shot(#{ out: out, idx: 0, frames: 200, frozen: true }),
        shots::shot(#{ out: out, idx: 1, frames: 300, frozen: true, overlay: true, frame: fly }),
    ])
}
```

| Field | Meaning |
|---|---|
| `out`, `idx` | the shots folder and the index from 0 |
| `frames`, `fps` | pictures in the shot, and the rate (25 by default) |
| `frozen` | see §7 |
| `overlay` | show key presses; use it only while something is flown |
| `begin` | optional `\|m\|`, once at the start |
| `frame` | optional `\|m, f\|`, once per picture with its index |

`episode` runs the shots in order and then `recording_finish()`. A shot of 200 frames writes pictures 0 to 199. A shot closes only when `shot_frame()` reports `-1`, so the next one never starts in the same tick. Callbacks follow the
[task contract](architecture/rhai-task-tree.md#leaf-callback-contract).

---

## 9. Driving a recording from a scene

```usda
def Xform "Vehicle" ( prepend references = @lunco://vessels/rovers/six_wheel_rover.usda@</SixWheelRover> )
{
    def Scope "Recorder" (prepend apiSchemas = ["LunCoProgramAPI"]) {
        uniform asset info:sourceAsset = @twin:/my_episode.rhai@
    }
}
```

> [!CAUTION]
> **Loading such a scene starts the recording and overwrites the output folder.** To look at the scene, deactivate the prim first: `over "Recorder" ( active = false ) {}`.

---

## 10. Determinism checklist

- **Physics**: `frozen: true` and one `shot_step()` per picture.
- **Shot length**: from `shot_frame()`.
- **Terrain**: the clock waits for the terrain of each picture. Worker speed changes only real time.
- **Contacts**: after bodies touch the ground, two runs can drift apart by centimetres in a minute. Take pictures that must match in one run, with `--record-cameras`.
- **Models**: a solver that is not deterministic, such as BDF, can differ between computers.
